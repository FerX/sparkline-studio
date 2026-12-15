use super::{Action, Hook, Mode};
use std::{
    path::Path,
    process::{Command, Stdio},
    sync::atomic::{AtomicBool, Ordering},
    time::{Duration, Instant},
};

impl Hook {
    pub fn validate(&self) -> Result<(), String> {
        if self.target.len() > 2048
            || self.target.chars().any(char::is_control)
            || !(1..=60).contains(&self.timeout_s)
            || self.delay_ms > 30_000
            || self.field.len() > 128
            || self.expected.len() > 512
            || (!self.event.can_wait() && self.mode != Mode::Async)
        {
            return Err("Invalid action settings".into());
        }
        if self.action == Action::Script {
            let path = Path::new(&self.target);
            if !path.is_absolute()
                || path.extension().is_some_and(|ext| {
                    ["bat", "cmd"]
                        .iter()
                        .any(|kind| ext.eq_ignore_ascii_case(kind))
                })
            {
                return Err("Select an absolute executable or Python path".into());
            }
        } else {
            let uri = self
                .target
                .parse::<ureq::http::Uri>()
                .map_err(|_| "Invalid action URL")?;
            if !matches!(uri.scheme_str(), Some("http" | "https"))
                || uri.host().is_none_or(str::is_empty)
                || uri.authority().is_some_and(|v| v.as_str().contains('@'))
            {
                return Err("Use HTTP or HTTPS without embedded credentials".into());
            }
            if !self.expected.is_empty() && self.field.is_empty() {
                return Err("Specify a response field".into());
            }
        }
        Ok(())
    }
    pub(super) fn execute(&self, cancel: &AtomicBool) -> Result<(), ()> {
        let timeout = Duration::from_secs(self.timeout_s.into());
        let begin = Instant::now();
        if self.action == Action::Script {
            let path = Path::new(&self.target);
            let mut command = if path
                .extension()
                .is_some_and(|ext| ext.eq_ignore_ascii_case("py"))
            {
                let mut cmd = Command::new(if cfg!(windows) { "python" } else { "python3" });
                cmd.arg(path);
                cmd
            } else {
                Command::new(path)
            };
            let mut child = command
                .env("SPARKLINE_EVENT", format!("{:?}", self.event))
                .stdin(Stdio::null())
                .stdout(Stdio::null())
                .stderr(Stdio::null())
                .spawn()
                .map_err(|_| ())?;
            loop {
                match child.try_wait() {
                    Ok(Some(exit)) if exit.success() => break,
                    Ok(None) if !cancel.load(Ordering::Acquire) && begin.elapsed() < timeout => {}
                    _ => {
                        let _ = child.kill();
                        let _ = child.wait();
                        return Err(());
                    }
                }
                std::thread::sleep(Duration::from_millis(15));
            }
        } else {
            let agent: ureq::Agent = ureq::Agent::config_builder()
                .proxy(None)
                .timeout_global(Some(timeout))
                .max_redirects(0)
                .http_status_as_error(false)
                .build()
                .into();
            let mut response = match self.action {
                Action::Post => agent
                    .post(&self.target)
                    .send_json(serde_json::json!({"event":self.event})),
                _ => agent.get(&self.target).call(),
            }
            .map_err(|_| ())?;
            if !response.status().is_success() {
                return Err(());
            }
            if !self.field.is_empty() {
                let value: serde_json::Value = response
                    .body_mut()
                    .with_config()
                    .limit(65536)
                    .read_json()
                    .map_err(|_| ())?;
                let field = value.get(&self.field).ok_or(())?;
                if !matches!(
                    field,
                    serde_json::Value::String(_)
                        | serde_json::Value::Bool(_)
                        | serde_json::Value::Number(_)
                ) || field
                    .as_str()
                    .map_or_else(|| field.to_string(), str::to_owned)
                    != self.expected
                {
                    return Err(());
                }
            }
        }
        if begin.elapsed() > timeout {
            return Err(());
        }
        let start = Instant::now();
        while start.elapsed() < Duration::from_millis(self.delay_ms.into()) {
            if cancel.load(Ordering::Acquire) {
                return Err(());
            }
            std::thread::sleep(Duration::from_millis(15));
        }
        Ok(())
    }
}
