//! Bounded visible-only symbol decorations.
use super::*;
use std::collections::VecDeque;

const CAPACITY: usize = 256;
type ResultBatch = (u64, Vec<(String, Result<Vec<u8>, String>)>);

pub(super) struct Thumbnails {
    entries: VecDeque<(String, Result<egui::TextureHandle, String>)>,
    receiver: Option<mpsc::Receiver<ResultBatch>>,
    cancel: Arc<AtomicBool>,
    generation: u64,
}
impl Default for Thumbnails {
    fn default() -> Self {
        Self {
            entries: VecDeque::new(),
            receiver: None,
            cancel: Arc::new(AtomicBool::new(false)),
            generation: 0,
        }
    }
}
impl Thumbnails {
    pub(super) fn clear(&mut self) {
        self.cancel.store(true, Ordering::Relaxed);
        self.entries.clear();
        self.generation = self.generation.wrapping_add(1);
    }
    pub(super) fn texture(&self, id: &str) -> Option<&egui::TextureHandle> {
        self.entries
            .iter()
            .find(|(key, _)| key == id)?
            .1
            .as_ref()
            .ok()
    }
    pub(super) fn error(&self, id: &str) -> Option<&str> {
        self.entries
            .iter()
            .find(|(key, _)| key == id)?
            .1
            .as_ref()
            .err()
            .map(String::as_str)
    }
    pub(super) fn request(&mut self, ctx: &egui::Context, visible: Vec<SymbolEntry>) {
        if let Some(receiver) = &self.receiver {
            match receiver.try_recv() {
                Ok((generation, results)) => {
                    self.receiver = None;
                    if generation == self.generation {
                        for (id, result) in results {
                            let texture = result.map(|rgba| {
                                ctx.load_texture(
                                    format!("symbol-thumbnail-{generation}-{id}"),
                                    egui::ColorImage::from_rgba_premultiplied([80, 80], &rgba),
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
                    ctx.request_repaint_after(std::time::Duration::from_millis(20));
                    return;
                }
                Err(mpsc::TryRecvError::Disconnected) => self.receiver = None,
            }
        }
        let requested: Vec<_> = visible
            .into_iter()
            .filter(|entry| !self.entries.iter().any(|(id, _)| id == &entry.stored.id))
            .take(16)
            .collect();
        if requested.is_empty() {
            return;
        }
        self.cancel = Arc::new(AtomicBool::new(false));
        let cancel = Arc::clone(&self.cancel);
        let generation = self.generation;
        let (sender, receiver) = mpsc::channel();
        std::thread::spawn(move || {
            let mut results = Vec::new();
            for entry in requested {
                if cancel.load(Ordering::Relaxed) {
                    return;
                }
                let result = entry.thumbnail_rgba(&cancel);
                results.push((entry.stored.id, result));
            }
            if !cancel.load(Ordering::Relaxed) {
                let _ = sender.send((generation, results));
            }
        });
        self.receiver = Some(receiver);
        ctx.request_repaint_after(std::time::Duration::from_millis(20));
    }
}
impl Drop for Thumbnails {
    fn drop(&mut self) {
        self.cancel.store(true, Ordering::Relaxed);
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn cache_is_bounded_and_cancelled_generation_cannot_publish() {
        let ctx = egui::Context::default();
        let mut cache = Thumbnails::default();
        let (sender, receiver) = mpsc::channel();
        cache.receiver = Some(receiver);
        sender
            .send((
                0,
                (0..CAPACITY + 2)
                    .map(|id| (id.to_string(), Ok(vec![255; 80 * 80 * 4])))
                    .collect(),
            ))
            .unwrap();
        cache.request(&ctx, Vec::new());
        assert_eq!(cache.entries.len(), CAPACITY);
        cache
            .entries
            .push_back(("unsupported".into(), Err("Unsupported filter".into())));
        assert_eq!(cache.error("unsupported"), Some("Unsupported filter"));
        assert!(cache.texture("unsupported").is_none());
        assert!(cache.error("pending").is_none());
        cache.entries.pop_back();
        assert!(cache.texture("0").is_none());
        assert!(cache.texture(&(CAPACITY + 1).to_string()).is_some());
        let (sender, receiver) = mpsc::channel();
        cache.receiver = Some(receiver);
        let old_cancel = Arc::clone(&cache.cancel);
        cache.clear();
        cache.request(
            &ctx,
            vec![SymbolCatalog::builtins()
                .get("sparkline:arrow")
                .unwrap()
                .clone()],
        );
        assert!(Arc::ptr_eq(&old_cancel, &cache.cancel));
        assert!(old_cancel.load(Ordering::Relaxed));
        sender
            .send((0, vec![("obsolete".into(), Ok(vec![255; 80 * 80 * 4]))]))
            .unwrap();
        cache.request(&ctx, Vec::new());
        assert!(cache.entries.is_empty());
        assert!(cache.receiver.is_none());
    }
}
