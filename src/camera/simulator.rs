//! Deterministic source used only by tests and development builds.
use super::{Fault, Frame, Result, Stop};
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Signal {
    Frame,
    Removed,
    Denied,
    Stalled,
}
impl Signal {
    pub fn capture(self, stop: &Stop, render: impl FnOnce() -> Result<Frame>) -> Result<Frame> {
        stop.check()?;
        match self {
            Self::Frame => render(),
            Self::Removed => Err(Fault::Unavailable),
            Self::Denied => Err(Fault::Permission),
            Self::Stalled => {
                for _ in 0..50 {
                    std::thread::sleep(std::time::Duration::from_millis(10));
                    stop.check()?
                }
                Err(Fault::Timeout)
            }
        }
    }
}
#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn virtual_source_never_reuses_image_on_failure() {
        let stop = Stop::default();
        let shot = || Frame::generate([64, 80], &stop, |[x, y]| [x as u8, y as u8, 17]);
        assert_eq!(
            &Signal::Frame.capture(&stop, shot).unwrap().rgb()[192..195],
            &[0, 1, 17]
        );
        assert_eq!(
            Signal::Removed.capture(&stop, shot).unwrap_err(),
            Fault::Unavailable
        );
        assert_eq!(
            Signal::Denied.capture(&stop, shot).unwrap_err(),
            Fault::Permission
        );
        stop.cancel();
        assert_eq!(
            Signal::Stalled.capture(&stop, shot).unwrap_err(),
            Fault::Cancelled
        );
    }
}
mod scene;
pub use scene::*;
