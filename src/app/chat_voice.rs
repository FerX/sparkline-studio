//! Cancellable local dictation; final text is inert composer input only.
use std::{
    io::{BufRead, BufReader, Read, Write},
    process::{Child, Command, Stdio},
    sync::{Arc, Mutex},
    time::{Duration, Instant},
};

#[derive(Debug, serde::Deserialize)]
#[serde(deny_unknown_fields)]
struct Event {
    kind: String,
    text: String,
}

const MAX_EVENT_BYTES: u64 = 64 * 1024;
const EXIT_TIMEOUT: Duration = Duration::from_secs(5);

enum Report {
    Status(Event),
    Closing(Instant),
    Final(Event, Instant),
}

fn worker_error() -> Event {
    Event {
        kind: "error".into(),
        text: "worker".into(),
    }
}

// Interim words are never shown. They must not overwrite the recording state
// that enables Stop, even if several events arrive between two frames.
fn read_events(mut reader: impl BufRead, mut publish: impl FnMut(Report)) {
    let mut line = Vec::new();
    loop {
        line.clear();
        if reader
            .by_ref()
            .take(MAX_EVENT_BYTES)
            .read_until(b'\n', &mut line)
            .is_err()
            || !line.ends_with(b"\n")
        {
            break;
        }
        let Ok(event) = serde_json::from_slice::<Event>(&line) else {
            break;
        };
        match event.kind.as_str() {
            "partial" => continue,
            "state"
                if matches!(
                    event.text.as_str(),
                    "permission" | "recording" | "transcribing"
                ) =>
            {
                publish(Report::Status(event));
            }
            "error" | "cancelled" => {
                publish(Report::Status(event));
                return;
            }
            "final" => {
                let since = Instant::now();
                publish(Report::Closing(since));
                if matches!(reader.fill_buf(), Ok([])) {
                    publish(Report::Final(event, since));
                    return;
                }
                break;
            }
            _ => break,
        }
    }
    publish(Report::Status(worker_error()));
}

pub(super) struct Voice {
    child: Option<Child>,
    latest: Arc<Mutex<Option<Report>>>,
    pub state: String,
    pub epoch: u64,
    pub conversation: usize,
    pub draft: String,
}

pub(super) fn available() -> bool {
    cfg!(target_os = "macos") && worker_path().is_some_and(|p| p.is_file())
}
fn worker_path() -> Option<std::path::PathBuf> {
    Some(
        std::env::current_exe()
            .ok()?
            .parent()?
            .join("sparkline-speech-worker"),
    )
}
impl Voice {
    pub fn start(
        epoch: u64,
        conversation: usize,
        draft: String,
        locale: &str,
    ) -> Result<Self, String> {
        if !available() {
            return Err("unavailable".into());
        }
        let mut command = Command::new(worker_path().ok_or("unavailable")?);
        command
            .arg(locale)
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::null());
        Self::spawn(command, epoch, conversation, draft)
    }
    fn spawn(
        mut command: Command,
        epoch: u64,
        conversation: usize,
        draft: String,
    ) -> Result<Self, String> {
        let mut child = command.spawn().map_err(|_| "worker")?;
        let stdout = child.stdout.take().ok_or("worker")?;
        let latest = Arc::new(Mutex::new(None));
        let publish = latest.clone();
        let reader = std::thread::Builder::new()
            .name("sparkline-speech-events".into())
            .spawn(move || {
                read_events(BufReader::new(stdout), |report| {
                    if let Ok(mut latest) = publish.lock() {
                        *latest = Some(report);
                    }
                });
            });
        if reader.is_err() {
            let _ = child.kill();
            let _ = child.wait();
            return Err("worker".into());
        }
        Ok(Self {
            child: Some(child),
            latest,
            state: "permission".into(),
            epoch,
            conversation,
            draft,
        })
    }
    pub fn stop(&mut self) {
        if let Some(stdin) = self.child.as_mut().and_then(|c| c.stdin.as_mut()) {
            let _ = writeln!(stdin, "stop");
        }
        self.state = "transcribing".into();
    }
    fn poll(&mut self) -> Option<Event> {
        let mut latest = self.latest.lock().ok()?;
        let report = latest.as_ref()?;
        if let Report::Closing(since) | Report::Final(_, since) = report {
            self.state = "transcribing".into();
            let status = self.child.as_mut()?.try_wait();
            match status {
                Ok(Some(exit)) if !exit.success() => return Some(worker_error()),
                Err(_) => return Some(worker_error()),
                Ok(Some(_)) if matches!(report, Report::Final(..)) => {}
                _ if since.elapsed() >= EXIT_TIMEOUT => return Some(worker_error()),
                _ => return None,
            }
        }
        match latest.take()? {
            Report::Status(event) | Report::Final(event, _) => Some(event),
            Report::Closing(_) => None,
        }
    }
}
impl Drop for Voice {
    fn drop(&mut self) {
        if let Some(mut child) = self.child.take() {
            let _ = child.kill();
            let _ = std::thread::Builder::new()
                .name("sparkline-speech-reaper".into())
                .spawn(move || {
                    let _ = child.wait();
                });
        }
    }
}

fn append(draft: &str, speech: &str) -> String {
    if speech.trim().is_empty() {
        return draft.to_owned();
    }
    format!(
        "{}{}{}",
        draft,
        if draft.is_empty() || draft.ends_with(char::is_whitespace) {
            ""
        } else {
            " "
        },
        speech.trim()
    )
}

impl super::Studio {
    pub(super) fn start_chat_voice(&mut self) {
        if self.chat.voice.is_some() || self.chat.job.is_some() || self.chat_edit_busy() {
            return;
        }
        let locale =
            match super::localization::locale_for_preference(self.preferences.display.language) {
                super::localization::UiLocale::Italian => "it-IT",
                super::localization::UiLocale::English => "en-US",
            };
        match Voice::start(
            self.chat.epoch,
            self.chat.active,
            self.chat.conversations[self.chat.active].draft.clone(),
            locale,
        ) {
            Ok(voice) => {
                self.chat.voice = Some(voice);
                self.chat.error = None;
            }
            Err(code) => {
                self.chat.error = Some(super::localization::text_for(
                    super::localization::locale_for_preference(self.preferences.display.language),
                    &format!("chat.voice.{code}"),
                ))
            }
        }
    }
    pub(super) fn poll_chat_voice(&mut self, ctx: &eframe::egui::Context) {
        let Some(voice) = &mut self.chat.voice else {
            return;
        };
        if !self.chat.visible
            || voice.epoch != self.chat.epoch
            || voice.conversation != self.chat.active
        {
            self.chat.voice = None;
            return;
        }
        if let Some(event) = voice.poll() {
            match event.kind.as_str() {
                "state" => voice.state = event.text,
                "final" => {
                    let draft = &mut self.chat.conversations[self.chat.active].draft;
                    if *draft == voice.draft {
                        *draft = append(draft, &event.text);
                        self.chat.history.changed();
                    } else {
                        self.chat.error = Some(super::localization::text(ctx, "chat.voice.stale"));
                    }
                    self.chat.voice = None;
                }
                "cancelled" => self.chat.voice = None,
                _ => {
                    self.chat.error = Some(super::localization::text(
                        ctx,
                        &format!(
                            "chat.voice.{}",
                            if [
                                "permission",
                                "language",
                                "unavailable",
                                "device",
                                "recognition"
                            ]
                            .contains(&event.text.as_str())
                            {
                                &event.text
                            } else {
                                "worker"
                            }
                        ),
                    ));
                    self.chat.voice = None;
                }
            }
        }
        if self.chat.voice.is_some() {
            ctx.request_repaint_after(std::time::Duration::from_millis(30));
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn interim_words_never_displace_recording_between_frames() {
        let input = concat!(
            "{\"kind\":\"state\",\"text\":\"recording\"}\n",
            "{\"kind\":\"partial\",\"text\":\"one\"}\n",
            "{\"kind\":\"partial\",\"text\":\"two\"}\n",
            "{\"kind\":\"cancelled\",\"text\":\"\"}\n",
        );
        let mut states = Vec::new();
        read_events(input.as_bytes(), |event| match event {
            Report::Status(event) => states.push((event.kind, event.text)),
            _ => panic!("unexpected final result"),
        });
        assert_eq!(
            states,
            [
                ("state".into(), "recording".into()),
                ("cancelled".into(), "".into())
            ]
        );
    }

    #[test]
    fn exactly_one_bounded_terminated_final_is_required() {
        fn last(input: &str) -> Report {
            let mut last = None;
            read_events(input.as_bytes(), |report| last = Some(report));
            last.unwrap()
        }
        let line = |text: &str| format!("{{\"kind\":\"final\",\"text\":\"{text}\"}}\n");
        let text = "a".repeat(MAX_EVENT_BYTES as usize - line("").len());
        assert!(matches!(last(&line(&text)), Report::Final(event, _) if event.text==text));
        for invalid in [
            String::new(),
            line("cut").trim_end().to_owned(),
            line("one") + &line("two"),
            line("one") + "x",
            line(&(text + "a")),
            "{\"kind\":\"state\",\"text\":\"unknown\"}\n".to_owned(),
        ] {
            assert!(
                matches!(last(&invalid), Report::Status(event) if event.kind=="error" && event.text=="worker")
            );
        }
    }

    #[test]
    #[cfg(unix)]
    fn final_remains_pending_until_both_eof_and_successful_exit() {
        for close_stdout in [false, true] {
            let script = format!(
                "echo '{{\"kind\":\"final\",\"text\":\"held\"}}'; {} read command",
                if close_stdout { "exec 1>&-;" } else { "" }
            );
            let mut voice = fixture_voice(1, 0, "kept".into(), &script);
            let start = Instant::now();
            loop {
                let ready = match voice.latest.lock().unwrap().as_ref() {
                    Some(Report::Final(..)) => close_stdout,
                    Some(Report::Closing(_)) => !close_stdout,
                    _ => false,
                };
                if ready {
                    break;
                }
                assert!(start.elapsed() < Duration::from_secs(5));
                std::thread::sleep(Duration::from_millis(5));
            }
            assert!(voice.poll().is_none());
            assert_eq!(voice.state, "transcribing");
            match voice.latest.lock().unwrap().as_mut().unwrap() {
                Report::Final(_, since) | Report::Closing(since) => *since -= EXIT_TIMEOUT,
                _ => panic!("pending result lost"),
            }
            assert_eq!(voice.poll().unwrap().kind, "error");
        }
    }

    #[test]
    fn dictation_preserves_reference_markers_unicode_and_existing_whitespace() {
        assert_eq!(
            append("@ref1 sposta", "  di 2,5 mm  "),
            "@ref1 sposta di 2,5 mm"
        );
        assert_eq!(append("caffè\n", "Page due"), "caffè\nPage due");
        assert_eq!(append("prior", "  "), "prior");
    }
    #[cfg(unix)]
    fn fixture_voice(epoch: u64, conversation: usize, draft: String, script: &str) -> Voice {
        let mut command = Command::new("/bin/sh");
        command
            .args(["-c", script])
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::null());
        Voice::spawn(command, epoch, conversation, draft).unwrap()
    }
    #[test]
    #[cfg(unix)]
    fn final_is_editable_input_only_and_stale_hidden_or_changed_context_never_adopts() {
        for mode in [
            "current",
            "changed draft",
            "hidden",
            "other conversation",
            "other document",
            "failure",
            "abnormal exit",
            "duplicate final",
        ] {
            let ctx = eframe::egui::Context::default();
            let mut app = super::super::Studio::initialize(&ctx, false, None);
            app.chat.visible = true;
            app.chat.conversations[0].draft = "@ref1 sposta".into();
            let before = app.doc.clone();
            let script = if mode == "abnormal exit" {
                r#"echo '{"kind":"final","text":"discard me"}'; exit 9"#
            } else if mode == "duplicate final" {
                r#"echo '{"kind":"final","text":"discard me"}'; echo '{"kind":"final","text":"duplicate"}'"#
            } else if mode == "failure" {
                "printf '%s\n' '{\"kind\":\"error\",\"text\":\"permission\"}'"
            } else {
                "printf '%s\n' '{\"kind\":\"final\",\"text\":\"di 2,5 mm\"}'"
            };
            app.chat.voice = Some(fixture_voice(
                app.chat.epoch,
                0,
                app.chat.conversations[0].draft.clone(),
                script,
            ));
            match mode {
                "changed draft" => app.chat.conversations[0].draft = "new draft".into(),
                "hidden" => app.chat.visible = false,
                "other conversation" => {
                    app.chat.conversations.push(Default::default());
                    app.chat.active = 1;
                }
                "other document" => app.chat.epoch += 1,
                _ => {}
            }
            let start = std::time::Instant::now();
            while app.chat.voice.is_some() {
                app.poll_chat_voice(&ctx);
                assert!(start.elapsed() < std::time::Duration::from_secs(5));
                std::thread::sleep(std::time::Duration::from_millis(5));
            }
            assert_eq!(app.doc, before);
            assert!(app.chat.job.is_none());
            assert!(app.chat.conversations.iter().all(|c| c.messages.is_empty()));
            assert_eq!(
                app.chat.conversations[0].draft,
                if mode == "current" {
                    "@ref1 sposta di 2,5 mm"
                } else if mode == "changed draft" {
                    "new draft"
                } else {
                    "@ref1 sposta"
                }
            );
        }
    }
    #[test]
    #[cfg(unix)]
    fn stop_completes_but_cancel_reaps_the_process() {
        let mut voice=fixture_voice(1,0,"kept".into(),"read command; if [ \"$command\" = stop ]; then printf '%s\n' '{\"kind\":\"final\",\"text\":\"Page due\"}'; fi");
        voice.stop();
        let start = std::time::Instant::now();
        loop {
            if let Some(event) = voice.poll() {
                assert_eq!(event.kind, "final");
                assert_eq!(event.text, "Page due");
                break;
            }
            assert!(start.elapsed() < std::time::Duration::from_secs(5));
            std::thread::sleep(std::time::Duration::from_millis(5));
        }
        let mut voice = fixture_voice(1, 0, "kept".into(), "read command");
        let child = voice.child.take().unwrap();
        let pid = child.id();
        voice.child = Some(child);
        drop(voice);
        let start = std::time::Instant::now();
        while Command::new("/bin/kill")
            .args(["-0", &pid.to_string()])
            .stderr(Stdio::null())
            .status()
            .unwrap()
            .success()
        {
            assert!(start.elapsed() < std::time::Duration::from_secs(5));
            std::thread::sleep(std::time::Duration::from_millis(5));
        }
    }
}
