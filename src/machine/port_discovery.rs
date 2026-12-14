//! Single-flight serial enumeration; no port opening, UI access, or blocking Drop.
use super::{available_serial_ports, SerialPortChoice};
use std::{
    sync::{
        atomic::{AtomicBool, Ordering},
        mpsc, Arc,
    },
    time::{Duration, Instant},
};

type Ports = Result<Vec<SerialPortChoice>, String>;
type Enumerator = Arc<dyn Fn() -> Ports + Send + Sync>;
static ENUMERATING: AtomicBool = AtomicBool::new(false);
const DEADLINE: Duration = Duration::from_secs(3);

struct EnumerationLease;
impl Drop for EnumerationLease {
    fn drop(&mut self) {
        ENUMERATING.store(false, Ordering::Release);
    }
}
fn enumerate_owned() -> Ports {
    ENUMERATING
        .compare_exchange(false, true, Ordering::AcqRel, Ordering::Acquire)
        .map_err(|_| "A previous port search is still finishing".to_owned())?;
    let _lease = EnumerationLease;
    // Isolated debug walkthrough only; never delays the UI thread or opens ports.
    #[cfg(debug_assertions)]
    if std::env::args().any(|arg| arg == "--automation-dir") {
        if let Some(ms) = std::env::var("SPARKLINE_PORT_SEARCH_DELAY_MS")
            .ok()
            .and_then(|s| s.parse::<u64>().ok())
            .filter(|ms| (100..=10_000).contains(ms))
        {
            std::thread::sleep(Duration::from_millis(ms));
        }
    }
    // Private native restart walkthrough: synthetic enumeration only, no port opens.
    #[cfg(debug_assertions)]
    if std::env::args().any(|arg| arg == "--automation-dir") {
        if let Ok(mode) = std::env::var("SPARKLINE_USB_FIXTURE559") {
            let paths: &[&str] = match mode.as_str() {
                "original" => &["fixture-usb-A"],
                "moved" | "no-serial" => &["fixture-usb-B"],
                "duplicate" => &["fixture-usb-B", "fixture-usb-C"],
                _ => &[],
            };
            if !paths.is_empty() {
                return Ok(paths
                    .iter()
                    .map(|path| SerialPortChoice {
                        path: (*path).into(),
                        description: "Synthetic USB (test only)".into(),
                        usb: Some(super::UsbPortIdentity {
                            vid: 0x1209,
                            pid: 0x559,
                            serial: (mode != "no-serial").then(|| "synthetic559".into()),
                        }),
                    })
                    .collect());
            }
        }
    }
    available_serial_ports()
}

pub(crate) struct PortDiscovery {
    enumerate: Enumerator,
    pending: Option<(mpsc::Receiver<Ports>, u64, Instant)>,
    generation: u64,
    pub(crate) error: Option<String>,
    pub(crate) timed_out: bool,
}
impl Default for PortDiscovery {
    fn default() -> Self {
        Self::new(Arc::new(enumerate_owned))
    }
}
impl PortDiscovery {
    fn new(enumerate: Enumerator) -> Self {
        Self {
            enumerate,
            pending: None,
            generation: 0,
            error: None,
            timed_out: false,
        }
    }
    pub(crate) fn busy(&self) -> bool {
        self.pending.is_some()
    }
    pub(crate) fn refresh(&mut self) {
        self.generation = self.generation.wrapping_add(1);
        if self.pending.is_none() {
            self.start();
        }
    }
    fn start(&mut self) {
        let enumerate = self.enumerate.clone();
        let (tx, rx) = mpsc::sync_channel(1);
        self.error = None;
        self.timed_out = false;
        match std::thread::Builder::new()
            .name("serial-port-search".into())
            .spawn(move || {
                let result = enumerate();
                let _ = tx.send(result);
            }) {
            Ok(_) => self.pending = Some((rx, self.generation, Instant::now())),
            Err(error) => self.error = Some(format!("Cannot start port search: {error}")),
        }
    }
    /// A timed-out call still owns its slot. Repeated refreshes coalesce into one
    /// newest request, started only after the old operation has actually returned.
    pub(crate) fn poll(&mut self, now: Instant) -> Option<Vec<SerialPortChoice>> {
        let (rx, generation, started) = self.pending.as_ref()?;
        let result = match rx.try_recv() {
            Ok(result) => Some(result),
            Err(mpsc::TryRecvError::Disconnected) => Some(Err("Port search worker stopped".into())),
            Err(mpsc::TryRecvError::Empty) => None,
        };
        let generation = *generation;
        if let Some(result) = result {
            self.pending = None;
            if generation != self.generation {
                self.start();
                return None;
            }
            self.timed_out = false;
            match result {
                Ok(ports) => {
                    self.error = None;
                    return Some(ports);
                }
                Err(error) => self.error = Some(error),
            }
        } else if now.saturating_duration_since(*started) >= DEADLINE {
            self.timed_out = true;
            self.error = Some(
                "Port search is taking too long; the existing worker still owns the search".into(),
            );
        }
        None
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::{atomic::AtomicUsize, Mutex};
    #[test]
    fn communication548_blocked_search_is_single_flight_coalesces_and_rejects_stale_result() {
        let (release, wait) = mpsc::channel();
        let wait = Mutex::new(wait);
        let calls = Arc::new(AtomicUsize::new(0));
        let count = calls.clone();
        let mut search = PortDiscovery::new(Arc::new(move || {
            let i = count.fetch_add(1, Ordering::SeqCst);
            if i == 0 {
                wait.lock().unwrap().recv().unwrap();
            }
            Ok(vec![SerialPortChoice {
                path: format!("port-{i}"),
                description: "fixture".into(),
                usb: None,
            }])
        }));
        search.refresh();
        while calls.load(Ordering::SeqCst) == 0 {
            std::thread::yield_now();
        }
        for _ in 0..100 {
            search.refresh();
        }
        assert!(search.poll(Instant::now() + DEADLINE).is_none());
        assert!(search.timed_out && search.busy());
        assert_eq!(calls.load(Ordering::SeqCst), 1);
        release.send(()).unwrap();
        let until = Instant::now() + Duration::from_secs(2);
        let ports = loop {
            if let Some(ports) = search.poll(Instant::now()) {
                break ports;
            }
            assert!(Instant::now() < until);
            std::thread::yield_now();
        };
        assert_eq!(ports[0].path, "port-1");
        assert_eq!(calls.load(Ordering::SeqCst), 2);
        assert!(!search.busy() && search.error.is_none());
    }
    #[test]
    fn communication548_dropping_owner_never_waits_for_blocked_os_call() {
        let (release, wait) = mpsc::channel();
        let wait = Mutex::new(wait);
        let (started, started_rx) = mpsc::channel();
        let mut search = PortDiscovery::new(Arc::new(move || {
            started.send(()).unwrap();
            wait.lock().unwrap().recv().unwrap();
            Ok(vec![])
        }));
        search.refresh();
        started_rx.recv_timeout(Duration::from_secs(2)).unwrap();
        drop(search);
        release.send(()).unwrap();
    }
}
