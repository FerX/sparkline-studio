//! A live view has no path to placement, automation or the document.
use super::{Fault, Frame, Result, Slot, Stop};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

pub struct Sample {
    pub time: Instant,
    pub frame: Frame,
    pub sequence: u64,
}
impl Sample {
    pub fn stale(&self, now: Instant) -> bool {
        now.saturating_duration_since(self.time) > Duration::from_secs(2)
    }
}
pub struct Feed {
    task: Slot<()>,
    latest: Arc<Mutex<Option<Sample>>>,
    error: Option<Fault>,
}
impl Feed {
    pub fn spawn(
        run: impl FnOnce(&Stop, &mut dyn FnMut(Frame) -> bool) -> Result<()> + Send + 'static,
    ) -> Result<Self> {
        let latest = Arc::new(Mutex::new(None));
        let send = latest.clone();
        let mut task = Slot::default();
        task.start(move |stop| {
            let mut last = None;
            let mut sequence = 0;
            let mut dimensions = None;
            let mut changed = false;
            let result = run(stop, &mut |frame| {
                if stop.check().is_err() {
                    return false;
                }
                if dimensions.get_or_insert(frame.size()) != &frame.size() {
                    changed = true;
                    return false;
                }
                let time = Instant::now();
                if last.is_some_and(|t| time.duration_since(t) < Duration::from_millis(100)) {
                    return true;
                }
                let [w, h] = frame.size();
                let step = w.max(h).div_ceil(640);
                let frame = if step <= 1 || w.min(h) / step < 64 {
                    frame
                } else {
                    let [cols, rows] = [w / step, h / step];
                    let mut rgb = Vec::with_capacity((cols * rows * 3) as usize);
                    for y in 0..rows {
                        for x in 0..cols {
                            let i = ((y * w + x) * step * 3) as usize;
                            rgb.extend_from_slice(&frame.rgb()[i..i + 3]);
                        }
                    }
                    let Ok(small) = Frame::from_rgb([cols, rows], rgb) else {
                        return false;
                    };
                    small
                };
                sequence += 1;
                last = Some(time);
                let Ok(mut slot) = send.lock() else {
                    return false;
                };
                *slot = Some(Sample {
                    time,
                    frame,
                    sequence,
                });
                true
            });
            if changed {
                Err(Fault::Stale)
            } else {
                result
            }
        })?;
        Ok(Self {
            task,
            latest,
            error: None,
        })
    }
    pub fn poll(&mut self) -> Result<Option<Sample>> {
        if let Some(result) = self.task.poll() {
            self.error = Some(result.err().unwrap_or(Fault::Unavailable))
        }
        if let Some(e) = self.error {
            return Err(e);
        }
        Ok(self.latest.lock().map_err(|_| Fault::Unavailable)?.take())
    }
    pub fn stop(&self) {
        self.task.cancel()
    }
}
#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn feed_replaces_samples_stops_and_detects_stalls() {
        let mut f = Feed::spawn(|stop, sink| {
            let frame = Frame::from_rgb([1280, 720], vec![8; 1280 * 720 * 3])?;
            while sink(frame.clone()) {
                std::thread::sleep(Duration::from_millis(5))
            }
            stop.check()
        })
        .unwrap();
        let start = Instant::now();
        let sample = loop {
            std::thread::sleep(Duration::from_millis(15));
            if let Some(sample) = f.poll().unwrap() {
                if sample.sequence >= 2 {
                    break sample;
                }
            }
            assert!(start.elapsed() < Duration::from_secs(4))
        };
        assert_eq!(sample.frame.size(), [640, 360]);
        assert!(sample.stale(sample.time + Duration::from_secs(3)));
        f.stop();
        while f.poll().is_ok() {
            assert!(start.elapsed() < Duration::from_secs(5));
            std::thread::yield_now()
        }
        assert!(matches!(f.poll(), Err(Fault::Cancelled)));
    }
    #[test]
    fn changed_format_ends_stream() {
        let mut f = Feed::spawn(|_, sink| {
            assert!(sink(Frame::from_rgb([64, 64], vec![0; 64 * 64 * 3])?));
            assert!(!sink(Frame::from_rgb([65, 64], vec![0; 65 * 64 * 3])?));
            Ok(())
        })
        .unwrap();
        let start = Instant::now();
        while f.poll().is_ok() {
            assert!(start.elapsed() < Duration::from_secs(5));
            std::thread::yield_now()
        }
        assert!(matches!(f.poll(), Err(Fault::Stale)));
    }
}
