//! Cancellation-aware read waits over the pinned ureq default connector.
use std::sync::{
    atomic::{AtomicBool, Ordering},
    Arc,
};
use std::time::{Duration, Instant};
use ureq::unversioned::transport::{
    Buffers, ConnectionDetails, Connector, DefaultConnector, NextTimeout, Transport,
};

#[derive(Debug)]
struct CancelConnector {
    cancel: Arc<AtomicBool>,
}
#[derive(Debug)]
struct CancelTransport {
    inner: Box<dyn Transport>,
    cancel: Arc<AtomicBool>,
}
fn cancelled() -> ureq::Error {
    std::io::Error::new(std::io::ErrorKind::Interrupted, "Chat request cancelled").into()
}
impl Connector for CancelConnector {
    type Out = CancelTransport;
    fn connect(
        &self,
        details: &ConnectionDetails,
        chained: Option<()>,
    ) -> Result<Option<Self::Out>, ureq::Error> {
        if self.cancel.load(Ordering::Acquire) {
            return Err(cancelled());
        }
        let inner = DefaultConnector::default().connect(details, chained)?;
        if self.cancel.load(Ordering::Acquire) {
            return Err(cancelled());
        }
        Ok(inner.map(|inner| CancelTransport {
            inner,
            cancel: self.cancel.clone(),
        }))
    }
}
impl Transport for CancelTransport {
    fn buffers(&mut self) -> &mut dyn Buffers {
        self.inner.buffers()
    }
    fn transmit_output(&mut self, amount: usize, timeout: NextTimeout) -> Result<(), ureq::Error> {
        if self.cancel.load(Ordering::Acquire) {
            return Err(cancelled());
        }
        // Bound an individual socket write here. ureq's configured send timers
        // also bound RecvResponse, so they must not be used for chat inference.
        let write_limit = Duration::from_secs(5);
        let timeout = if timeout
            .not_zero()
            .is_some_and(|after| *after <= write_limit)
        {
            timeout
        } else {
            NextTimeout {
                after: ureq::unversioned::transport::time::Duration::Exact(write_limit),
                reason: ureq::Timeout::SendBody,
            }
        };
        self.inner.transmit_output(amount, timeout)
    }
    fn await_input(&mut self, timeout: NextTimeout) -> Result<bool, ureq::Error> {
        let start = Instant::now();
        let budget = timeout.not_zero().map(|duration| *duration);
        loop {
            if self.cancel.load(Ordering::Acquire) {
                return Err(cancelled());
            }
            let remaining = budget.map(|b| b.saturating_sub(start.elapsed()));
            if remaining == Some(Duration::ZERO) {
                return Err(ureq::Error::Timeout(timeout.reason));
            }
            let slice = remaining
                .unwrap_or(Duration::from_millis(100))
                .min(Duration::from_millis(100));
            let slice = NextTimeout {
                after: ureq::unversioned::transport::time::Duration::Exact(slice),
                reason: timeout.reason,
            };
            match self.inner.await_input(slice) {
                Err(ureq::Error::Timeout(_)) => continue,
                result => return result,
            }
        }
    }
    fn is_open(&mut self) -> bool {
        !self.cancel.load(Ordering::Acquire) && self.inner.is_open()
    }
    fn is_tls(&self) -> bool {
        self.inner.is_tls()
    }
}

pub fn agent(endpoint: &str, seconds: Option<u64>, cancel: Arc<AtomicBool>) -> ureq::Agent {
    let config = ureq::Agent::config_builder()
        .https_only(endpoint.starts_with("https://"))
        .max_redirects(0)
        .timeout_global(seconds.map(Duration::from_secs))
        .timeout_resolve(Some(Duration::from_secs(5)))
        .timeout_connect(Some(Duration::from_secs(5)))
        .build();
    ureq::Agent::with_parts(
        config,
        CancelConnector { cancel },
        ureq::unversioned::resolver::DefaultResolver::default(),
    )
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::io::{Read, Write};
    use std::net::TcpListener;
    #[test]
    fn cancelled_header_wait_stops_without_replaying_the_request() {
        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        let addr = listener.local_addr().unwrap();
        let (ready, wait) = std::sync::mpsc::channel();
        let server = std::thread::spawn(move || {
            let (mut stream, _) = listener.accept().unwrap();
            let mut b = [0; 4096];
            let _ = stream.read(&mut b);
            ready.send(()).unwrap();
            std::thread::sleep(Duration::from_secs(2));
            let _ = stream.write_all(b"HTTP/1.1 200 OK\r\nContent-Length: 2\r\n\r\n{}");
        });
        let cancel = Arc::new(AtomicBool::new(false));
        let worker_cancel = cancel.clone();
        let worker = std::thread::spawn(move || {
            agent("http://127.0.0.1", None, worker_cancel)
                .get(format!("http://{addr}/"))
                .call()
                .is_err()
        });
        wait.recv_timeout(Duration::from_secs(3)).unwrap();
        let start = Instant::now();
        cancel.store(true, Ordering::Release);
        assert!(worker.join().unwrap());
        assert!(start.elapsed() < Duration::from_secs(1));
        server.join().unwrap();
    }
}
