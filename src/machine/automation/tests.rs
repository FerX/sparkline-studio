use super::*;
use std::io::{Read, Write};

fn until(f: impl Fn() -> bool) {
    for _ in 0..500 {
        if f() {
            return;
        }
        std::thread::sleep(Duration::from_millis(10));
    }
    panic!("Timed out waiting for the local action");
}

fn server(
    responses: Vec<(&'static str, &'static str)>,
) -> (String, std::thread::JoinHandle<Vec<String>>) {
    let listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
    let url = format!("http://{}/accessory", listener.local_addr().unwrap());
    let handle = std::thread::spawn(move || {
        responses
            .into_iter()
            .map(|(code, body)| {
                let (mut socket, _) = listener.accept().unwrap();
                socket
                    .set_read_timeout(Some(Duration::from_secs(3)))
                    .unwrap();
                let mut request = Vec::new();
                let mut buf = [0; 512];
                loop {
                    let n = socket.read(&mut buf).unwrap();
                    request.extend_from_slice(&buf[..n]);
                    let text = String::from_utf8_lossy(&request);
                    if n == 0
                        || text.contains("\r\n\r\n")
                            && (!text.starts_with("POST") || text.contains("\"event\""))
                    {
                        break;
                    }
                }
                write!(
                    socket,
                    "HTTP/1.1 {code}\r\nConnection: close\r\nContent-Length: {}\r\n\r\n{body}",
                    body.len()
                )
                .unwrap();
                String::from_utf8(request).unwrap()
            })
            .collect()
    });
    (url, handle)
}
#[test]
fn air792_http_retries_only_on_request_and_checks_json_before_delay() {
    let (url, worker) = server(vec![
        ("200 OK", r#"{"ready":false}"#),
        ("200 OK", r#"{"ready":true}"#),
    ]);
    let mut hook = Hook::new(Event::Start);
    hook.target = url;
    hook.field = "ready".into();
    hook.expected = "true".into();
    hook.mode = Mode::Required;
    hook.action = Action::Post;
    hook.delay_ms = 80;
    let run = Run::new(Settings {
        hooks: vec![hook],
        ..Default::default()
    })
    .unwrap();
    run.send(Event::Start);
    until(|| run.status().failed == Some(Event::Start));
    assert_eq!(run.status().waiting, Some(Event::Start));
    let before = std::time::Instant::now();
    run.monitor().retry();
    until(|| run.status().waiting.is_none());
    assert!(before.elapsed() >= Duration::from_millis(80));
    assert_eq!(run.status().failed, None);
    run.finish(Event::Completed);
    assert!(worker
        .join()
        .unwrap()
        .iter()
        .all(|body| body.starts_with("POST /accessory") && body.contains("\"Start\"")));
}

#[test]
fn air792_http_advisory_failure_continues_and_completion_runs_once() {
    let (url, worker) = server(vec![("503 Unavailable", ""), ("204 No Content", "")]);
    let mut start = Hook::new(Event::Start);
    start.target = url.clone();
    start.mode = Mode::Wait;
    let mut finish = Hook::new(Event::Completed);
    finish.target = url;
    let run = Run::new(Settings {
        hooks: vec![start, finish],
        ..Default::default()
    })
    .unwrap();
    run.send(Event::Start);
    until(|| run.status().waiting.is_none());
    assert_eq!(run.status().warning, Some(Event::Start));
    assert_eq!(run.status().failed, None);
    run.finish(Event::Completed);
    until(|| run.status().done);
    assert_eq!(worker.join().unwrap().len(), 2);
}

#[test]
fn air792_abandoned_start_and_configuration_boundaries() {
    let run = Run::new(Settings::default()).unwrap();
    let monitor = run.monitor();
    drop(run);
    until(|| monitor.status().done);
    let mut hook = Hook::new(Event::Stopped);
    hook.target = "http://127.0.0.1/stop".into();
    hook.mode = Mode::Required;
    assert!(hook.validate().is_err());
    hook.mode = Mode::Async;
    for target in [
        "file:///tmp/x",
        "http://name:secret@localhost",
        "http://",
        "x",
        "",
    ] {
        hook.target = target.into();
        assert!(hook.validate().is_err());
    }
    hook.action = Action::Script;
    hook.target = "relative.py".into();
    assert!(hook.validate().is_err());
    let mut settings = Settings {
        air: Air::External,
        ..Default::default()
    };
    assert!(settings.validate().is_err());
    for event in [Event::AirOn, Event::AirOff] {
        let mut h = Hook::new(event);
        h.mode = Mode::Required;
        h.target = "http://127.0.0.1".into();
        settings.hooks.push(h);
    }
    assert!(settings.validate().is_ok());
    settings.hooks[1].mode = Mode::Wait;
    assert!(settings.validate().is_err());
}

#[cfg(unix)]
#[test]
fn air792_python_runs_directly_and_stops_on_timeout() {
    let temp = tempfile::tempdir().unwrap();
    let file = temp.path().join("test action.py");
    std::fs::write(
        &file,
        "import os\nassert os.environ['SPARKLINE_EVENT']=='Paused'\n",
    )
    .unwrap();
    let mut hook = Hook::new(Event::Paused);
    hook.action = Action::Script;
    hook.target = file.to_str().unwrap().into();
    let monitor = Run::test(hook.clone()).unwrap();
    until(|| monitor.status().done);
    assert_eq!(monitor.status().warning, None);
    std::fs::write(file, "import time\ntime.sleep(10)\n").unwrap();
    hook.timeout_s = 1;
    let begin = std::time::Instant::now();
    let monitor = Run::test(hook).unwrap();
    until(|| monitor.status().done);
    assert_eq!(monitor.status().warning, Some(Event::Paused));
    assert!(begin.elapsed() < Duration::from_secs(4));
}
