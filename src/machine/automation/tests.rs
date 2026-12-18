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

fn external_relay(url: &str, events: &[Event]) -> Settings {
    Settings {
        air: Air::External,
        whole_job: true,
        hooks: [Event::AirOn, Event::AirOff]
            .iter()
            .chain(events)
            .map(|&event| {
                let mut hook = Hook::new(event);
                hook.target = url.to_owned();
                hook.action = Action::Post;
                if event.air() {
                    hook.mode = Mode::Required;
                }
                hook
            })
            .collect(),
    }
}

#[test]
fn air798_interruption_turns_external_air_off_once_before_notification() {
    for event in [Event::Stopped, Event::Error, Event::Disconnected] {
        let (url, worker) = server(vec![("200 OK", "{}"); 3]);
        let run = Run::new(external_relay(&url, &[event])).unwrap();
        run.send(Event::AirOn);
        until(|| run.status().waiting.is_none());
        run.finish(event);
        until(|| run.status().done);
        assert!(run.status().interrupted_off_confirmed);
        assert!(!run.status().unknown_air);
        assert_eq!(run.status().warning, None);
        for (request, expected) in
            worker
                .join()
                .unwrap()
                .iter()
                .zip([Event::AirOn, Event::AirOff, event])
        {
            assert!(request.contains(&format!("\"{expected:?}\"")));
        }
    }
}

#[test]
fn air798_failed_on_may_have_switched_relay_and_failed_off_stays_visible() {
    let (url, worker) = server(vec![("500 Error", ""); 2]);
    let run = Run::new(external_relay(&url, &[])).unwrap();
    run.send(Event::AirOn);
    until(|| run.status().failed == Some(Event::AirOn));
    run.finish(Event::Stopped);
    until(|| run.status().done);
    assert!(run.status().unknown_air);
    assert_eq!(run.status().warning, Some(Event::AirOff));
    assert!(!run.status().interrupted_off_confirmed);
    assert!(worker.join().unwrap()[1].contains("\"AirOff\""));
}

#[test]
fn air798_abandoned_snapshot_preserves_manual_air_but_admitted_drop_cleans_up() {
    let (url, worker) = server(vec![("200 OK", "{}")]);
    let run = Run::with_prior_air(external_relay(&url, &[]), true).unwrap();
    let monitor = run.monitor();
    drop(run);
    until(|| monitor.status().done);
    assert!(!monitor.status().interrupted_off_confirmed);
    let admitted = Run::with_prior_air(external_relay(&url, &[]), true).unwrap();
    let monitor = admitted.monitor();
    admitted.send(Event::Start);
    drop(admitted);
    until(|| monitor.status().done);
    assert!(monitor.status().interrupted_off_confirmed);
    assert!(worker.join().unwrap()[0].contains("\"AirOff\""));
}

#[test]
fn air798_already_off_is_not_repeated_and_successful_manual_on_is_preserved() {
    for off in [false, true] {
        let (url, worker) = server(vec![("200 OK", "{}"); 1 + usize::from(off)]);
        let run = Run::new(external_relay(&url, &[])).unwrap();
        run.send(Event::AirOn);
        until(|| run.status().waiting.is_none());
        if off {
            run.send(Event::AirOff);
            until(|| run.status().waiting.is_none());
            run.finish(Event::Error);
        } else {
            run.finish(Event::Completed);
        }
        until(|| run.status().done);
        assert_eq!(run.status().interrupted_off_confirmed, off);
        assert!(!run.status().unknown_air);
        assert_eq!(run.status().warning, None);
        worker.join().unwrap();
    }
}

#[test]
fn air798_old_settings_keep_layer_policy_and_disabled_masks_override() {
    let mut settings: Settings = serde_json::from_str(r#"{"air":"M7","hooks":[]}"#).unwrap();
    assert!(!settings.air_plan().whole_job);
    settings.whole_job = true;
    assert!(settings.air_plan().whole_job);
    settings.air = Air::Disabled;
    assert_eq!(settings.air_plan(), AirPlan::default());
}
