//! Bounded, display-only samples of exact physical outline faces.
use super::*;
use std::collections::VecDeque;

const CAPACITY: usize = 64;
const WIDTH: usize = 768;
const HEIGHT: usize = 60;
type SampleResult = (FontId, Result<Vec<u8>, String>);

#[derive(Default)]
pub(super) struct Samples {
    entries: VecDeque<(FontId, Result<egui::TextureHandle, String>)>,
    receiver: Option<mpsc::Receiver<(u64, Vec<SampleResult>)>>,
    cancel: WorkerCancel,
    generation: u64,
}

impl Samples {
    pub(super) fn clear(&mut self) {
        self.cancel.cancel();
        // Retain the occupied worker slot until completion/disconnection. Rapid
        // text edits must not accumulate still-running outline preparations.
        self.entries.clear();
        self.generation = self.generation.wrapping_add(1);
    }

    pub(super) fn texture(&self, id: FontId) -> Option<&egui::TextureHandle> {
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
        catalog: &Arc<FontCatalog>,
        text: &str,
        visible: Vec<FontId>,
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
                                    format!("font-sample-{generation}-{id:?}"),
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
        let catalog = Arc::clone(catalog);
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
            for id in requested {
                if cancel.load(Ordering::Acquire) {
                    return;
                }
                let result = catalog
                    .load(id)
                    .map_err(|error| error.to_string())
                    .and_then(|font| {
                        layout_outline(&font.bytes, font.face_index, &text, TextOptions::default())
                            .map_err(|error| error.to_string())
                    })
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
    if bounds.width() <= 0.0 || bounds.height() <= 0.0 {
        return Ok(vec![0; WIDTH * HEIGHT * 4]);
    }
    // Fixed-height sample, left aligned and clipped, like the legacy family row.
    let scale = (HEIGHT as f64 - 8.0) / bounds.height();
    let transform = kurbo::Affine::translate((4.0, 4.0))
        * kurbo::Affine::scale(scale)
        * kurbo::Affine::translate((-bounds.x0, -bounds.y0));
    let sample = transform * path.clone();
    let svg = format!("<svg xmlns=\"http://www.w3.org/2000/svg\" width=\"{WIDTH}\" height=\"{HEIGHT}\"><path fill=\"white\" d=\"{}\"/></svg>", sample.to_svg());
    crate::svg_io::render(&svg, WIDTH as u32, HEIGHT as u32)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn previous_text_result_cannot_populate_current_samples() {
        let ctx = egui::Context::default();
        let catalog = Arc::new(FontCatalog::bundled().unwrap());
        let id = catalog.entries()[0].id;
        let mut samples = Samples::default();
        let (sender, receiver) = mpsc::channel();
        samples.receiver = Some(receiver);
        let cancelled = Arc::clone(&samples.cancel.0);
        samples.clear();
        assert!(cancelled.load(Ordering::Acquire));
        assert!(samples.receiver.is_some());
        samples.request(&ctx, &catalog, "new text", vec![id]);
        assert!(
            Arc::ptr_eq(&cancelled, &samples.cancel.0),
            "the old worker still owns the slot"
        );
        sender
            .send((0, vec![(id, Ok(vec![255; WIDTH * HEIGHT * 4]))]))
            .unwrap();
        samples.request(&ctx, &catalog, "new text", Vec::new());
        assert!(samples.texture(id).is_none());
    }

    #[test]
    fn filled_sample_retains_counter_and_fixed_raster_bound() {
        let catalog = FontCatalog::bundled().unwrap();
        let font = catalog.load(catalog.entries()[0].id).unwrap();
        let layout =
            layout_outline(&font.bytes, font.face_index, "O", TextOptions::default()).unwrap();
        let pixels = raster_sample(&layout.path).unwrap();
        assert_eq!(pixels.len(), WIDTH * HEIGHT * 4);
        assert!(pixels.chunks_exact(4).any(|pixel| pixel[3] > 200));
        let middle: Vec<_> = pixels[HEIGHT / 2 * WIDTH * 4..(HEIGHT / 2 + 1) * WIDTH * 4]
            .chunks_exact(4)
            .map(|pixel| pixel[3] > 128)
            .collect();
        let transitions = middle.windows(2).filter(|pair| pair[0] != pair[1]).count();
        assert_eq!(
            transitions, 4,
            "two stems must remain separated by the O counter"
        );
    }
}
