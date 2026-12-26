//! Local still photographs. No connection to the machine or document.
use std::sync::{
    atomic::{AtomicBool, Ordering},
    Arc,
};
use std::thread::JoinHandle;

pub type Point = [f64; 2];
pub type Result<T> = std::result::Result<T, Fault>;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Fault {
    Dimensions,
    Cancelled,
    Busy,
    Unavailable,
    Timeout,
    Format,
    Permission,
    InvalidTarget,
    Inaccurate,
    Stale,
    Storage,
}
pub const MAX_PIXELS: usize = 3840 * 2160;
pub fn pixels([w, h]: [u32; 2]) -> Result<usize> {
    if !(64..=4096).contains(&w) || !(64..=4096).contains(&h) || (w * h) as usize > MAX_PIXELS {
        Err(Fault::Dimensions)
    } else {
        Ok((w * h) as usize)
    }
}

#[derive(Clone, Debug)]
pub struct Frame {
    size: [u32; 2],
    rgb: Arc<[u8]>,
    pub(crate) original: [u32; 2],
}
impl Frame {
    pub fn from_rgb(size: [u32; 2], rgb: Vec<u8>) -> Result<Self> {
        if pixels(size)? * 3 != rgb.len() {
            return Err(Fault::Dimensions);
        }
        Ok(Self {
            size,
            rgb: rgb.into(),
            original: size,
        })
    }
    pub fn size(&self) -> [u32; 2] {
        self.size
    }
    pub fn rgb(&self) -> &[u8] {
        &self.rgb
    }
    #[cfg(any(debug_assertions, test))]
    pub fn generate(
        size: [u32; 2],
        stop: &Stop,
        mut sample: impl FnMut(Point) -> [u8; 3],
    ) -> Result<Self> {
        let mut bytes = Vec::with_capacity(pixels(size)? * 3);
        for y in 0..size[1] {
            stop.check()?;
            for x in 0..size[0] {
                bytes.extend_from_slice(&sample([x as f64, y as f64]))
            }
        }
        Self::from_rgb(size, bytes)
    }
}

#[derive(Default, Clone)]
pub struct Stop(Arc<AtomicBool>);
impl Stop {
    pub fn flag(&self) -> &AtomicBool {
        &self.0
    }
    pub fn check(&self) -> Result<()> {
        if self.0.load(Ordering::Acquire) {
            Err(Fault::Cancelled)
        } else {
            Ok(())
        }
    }
    pub fn cancel(&self) {
        self.0.store(true, Ordering::Release)
    }
}

/// One outstanding shot or computation. Cancellation retires even an already
/// completed result, while the slot stays occupied until the worker exits.
pub struct Slot<T>(Option<(Stop, JoinHandle<Result<T>>)>);
impl<T> Default for Slot<T> {
    fn default() -> Self {
        Self(None)
    }
}
impl<T> Drop for Slot<T> {
    fn drop(&mut self) {
        self.cancel()
    }
}
impl<T> Slot<T> {
    pub fn busy(&self) -> bool {
        self.0.is_some()
    }
    pub fn cancel(&self) {
        if let Some((stop, _)) = &self.0 {
            stop.cancel()
        }
    }
    pub fn poll(&mut self) -> Option<Result<T>> {
        if !self.0.as_ref()?.1.is_finished() {
            return None;
        }
        let (stop, task) = self.0.take()?;
        let result = task.join().unwrap_or(Err(Fault::Unavailable));
        Some(stop.check().and(result))
    }
}
impl<T: Send + 'static> Slot<T> {
    pub fn start(&mut self, work: impl FnOnce(&Stop) -> Result<T> + Send + 'static) -> Result<()> {
        if self.busy() {
            return Err(Fault::Busy);
        }
        let token = Stop::default();
        let other = token.clone();
        let thread = std::thread::Builder::new()
            .name("camera".into())
            .spawn(move || {
                other.check()?;
                work(&other)
            })
            .map_err(|_| Fault::Unavailable)?;
        self.0 = Some((token, thread));
        Ok(())
    }
}

#[cfg(any(debug_assertions, test))]
pub mod simulator;

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn reject_partial_and_oversize() {
        assert_eq!(pixels([3840, 2160]), Ok(MAX_PIXELS));
        for s in [[4096, 4096], [u32::MAX, 0], [1, 1], [64, 4097]] {
            assert_eq!(pixels(s), Err(Fault::Dimensions))
        }
        assert_eq!(
            Frame::from_rgb([100, 100], vec![0; 9999]).unwrap_err(),
            Fault::Dimensions
        );
    }
    #[test]
    fn slot_discards_late_samples_and_releases_source() {
        let mut s = Slot::default();
        for i in 0..30 {
            s.start(move |_| Ok(i)).unwrap();
            assert_eq!(s.start(|_| Ok(999)), Err(Fault::Busy));
            if i % 2 == 0 {
                s.cancel()
            }
            let t = std::time::Instant::now();
            let result = loop {
                if let Some(r) = s.poll() {
                    break r;
                }
                assert!(t.elapsed().as_secs() < 5);
                std::thread::yield_now()
            };
            assert_eq!(
                result,
                if i % 2 == 0 {
                    Err(Fault::Cancelled)
                } else {
                    Ok(i)
                }
            );
        }
    }
}
pub mod contour;
pub mod input;
pub mod live;
pub mod optics;
pub mod plane;
pub mod region;
pub mod registration;
pub mod target;
