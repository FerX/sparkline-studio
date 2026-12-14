//! Failed turns keep a closed cause, repeat only when useful and send their request once.
#[cfg(unix)]
use super::*;
#[cfg(unix)]
use crate::assistant::chat::{ChatConnection, ChatMessage, ChatRole, ConnectionKind};
#[cfg(unix)]
use crate::assistant::chat_failure::TurnFailureCategory;
#[cfg(unix)]
use crate::document::Geometry;

#[test]
fn cli_guidance_keeps_transport_meaning_and_uses_both_catalogs() {
    use crate::app::localization::{set_locale, UiLocale};
    use crate::assistant::chat_failure::CliFailure;
    let ctx = eframe::egui::Context::default();
    for cause in [
        CliFailure::Missing,
        CliFailure::Start,
        CliFailure::Observe,
        CliFailure::ResponseLimit,
        CliFailure::UnsupportedOption,
        CliFailure::CodexAuth,
        CliFailure::ClaudeAuth,
        CliFailure::Authentication,
        CliFailure::Directory,
        CliFailure::Model,
        CliFailure::Signal,
        CliFailure::Exit(127),
        CliFailure::ReplyLimit,
        CliFailure::ClaudeJson,
        CliFailure::ClaudeFailed,
        CliFailure::ClaudeReply,
        CliFailure::CodexJson,
        CliFailure::CodexTrailing,
        CliFailure::CodexFailed,
        CliFailure::CodexMessage,
        CliFailure::CodexEvent,
        CliFailure::CodexIncomplete,
        CliFailure::CodexEmpty,
        CliFailure::Exit(i32::MIN),
    ] {
        set_locale(&ctx, UiLocale::English);
        let en = super::retry::cli_failure_text(&ctx, cause);
        assert_eq!(en, cause.message(), "{cause:?}");
        set_locale(&ctx, UiLocale::Italian);
        let it = super::retry::cli_failure_text(&ctx, cause);
        assert_ne!(en, it, "{cause:?}");
        assert!(!it.is_empty() && !it.contains("[missing:") && !it.contains('{'));
        if let CliFailure::Exit(code) = cause {
            assert!(it.contains(&code.to_string()));
        }
    }
}

#[test]
#[cfg(unix)]
fn cli_retry_shows_only_the_current_localized_cause_and_keeps_reports_closed() {
    use crate::app::localization::{set_locale, UiLocale};
    let _guard = crate::assistant::chat_transport::test_request_guard();
    for locale in [UiLocale::Italian, UiLocale::English] {
        let (mut app, ctx) = studio("");
        set_locale(&ctx, locale);
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("private-program");
        let connection = &mut app.preferences.assistant.chat.connections[0];
        connection.executable = path.to_string_lossy().into_owned();
        connection.arguments = vec![
            "-c".into(),
            "cat >/dev/null; echo private-text >&2; exit 127".into(),
        ];
        let revision = app.revision;
        app.chat.conversations[0].draft = "private request".into();
        app.send_chat(&ctx);
        finish(&mut app, &ctx);
        assert_eq!(
            app.chat.error,
            Some(super::text(&ctx, "chat.failure.cli.missing"))
        );
        assert!(app.has_chat_retry());
        std::os::unix::fs::symlink("/bin/sh", &path).unwrap();
        app.retry_chat(&ctx);
        finish(&mut app, &ctx);
        assert_eq!(
            app.chat.error,
            Some(crate::app::localization::text_with(
                &ctx,
                "chat.failure.cli.exit",
                &[("code", "127".into())]
            ))
        );
        assert!(app.has_chat_retry());
        assert_eq!(app.revision, revision);
        assert_eq!(app.chat.conversations[0].messages.len(), 1);
        let report = app.feedback_report(&ctx).metadata["ai_failures"].clone();
        assert_eq!(report.as_array().unwrap().len(), 2);
        assert_eq!(report[0]["category"], "process_start");
        assert_eq!(report[1]["category"], "process_exit");
        assert_eq!(report[0]["requests"], 1);
        assert_eq!(report[1]["requests"], 2);
        assert!(!report.to_string().contains("private"));
    }
}

#[cfg(unix)]
/// A custom program that always answers with the same bytes.
fn studio(answer: &str) -> (Studio, eframe::egui::Context) {
    let ctx = eframe::egui::Context::default();
    let mut app = Studio::initialize(&ctx, false, None);
    let mut connection = ChatConnection::codex();
    connection.kind = ConnectionKind::CustomCli;
    connection.executable = "/bin/sh".into();
    connection.arguments = vec![
        "-c".into(),
        "input=$(cat); printf '%s' \"$1\"".into(),
        "fixture".into(),
        answer.into(),
    ];
    app.preferences.assistant.chat.connections = vec![connection.clone()];
    app.preferences.assistant.chat.default_connection_id = connection.id.clone();
    app.chat.connection_id = connection.id;
    app.chat.conversations[0].disclosure = true;
    (app, ctx)
}
#[cfg(unix)]
fn finish(app: &mut Studio, ctx: &eframe::egui::Context) {
    let deadline = std::time::Instant::now() + std::time::Duration::from_secs(20);
    while app.chat.job.is_some() {
        assert!(
            std::time::Instant::now() < deadline,
            "chat turn did not end"
        );
        app.poll_chat(ctx);
        std::thread::sleep(std::time::Duration::from_millis(5));
    }
}
#[cfg(unix)]
fn long_history(bytes: usize) -> Vec<ChatMessage> {
    let mut missing = bytes;
    let mut history = Vec::new();
    while missing > 64 {
        let size = (missing - 48).min(32 * 1024);
        history.push(ChatMessage {
            role: ChatRole::User,
            text: "x".repeat(size),
        });
        missing -= size + 48;
    }
    history
}

#[test]
#[cfg(unix)]
fn failed_turn_is_recorded_without_content_and_repeats_its_request_once() {
    let _guard = crate::assistant::chat_transport::test_request_guard();
    let (mut app, ctx) = studio("private prose, not a structured reply");
    app.chat.conversations[0].draft = "private request about /Users/someone".into();
    app.send_chat(&ctx);
    finish(&mut app, &ctx);
    assert!(app.chat.error.is_some());
    assert!(app.has_chat_retry());
    assert!(!app.chat_retry_continues_steps());
    let report = app.feedback_report(&ctx).metadata["ai_failures"].clone();
    assert_eq!(report.as_array().unwrap().len(), 1);
    assert_eq!(report[0]["category"], "invalid_reply");
    assert_eq!(report[0]["connection"], "custom_cli");
    assert_eq!(report[0]["turn_index"], 0);
    // One correction was asked; the same text came back, so the turn stopped there.
    assert_eq!(report[0]["requests"], 2);
    assert_eq!(report[0]["rejected_replies"], 2);
    assert_eq!(report[0]["reply_defect"], "prose");
    assert_eq!(report[0]["applied_steps"], 0);
    assert!(!report.to_string().contains("private"));
    let first = app.chat.conversations[0].usage.requests[0]
        .estimate
        .history_bytes;

    app.retry_chat(&ctx);
    finish(&mut app, &ctx);
    let requests = &app.chat.conversations[0].usage.requests;
    assert_eq!(requests.len(), 4);
    assert_eq!(requests[2].estimate.history_bytes, first);
    // A second repeat still leaves the request out of the history.
    app.retry_chat(&ctx);
    finish(&mut app, &ctx);
    assert_eq!(
        app.chat.conversations[0].usage.requests[4]
            .estimate
            .history_bytes,
        first
    );
    assert_eq!(app.chat.conversations[0].messages.len(), 1);
}

/// Answers by how many correction requests the turn text already holds.
#[cfg(unix)]
fn by_corrections(app: &mut Studio, cases: &str) {
    app.preferences.assistant.chat.connections[0].arguments[1] = format!(
        "input=$(cat); n=$(printf '%s' \"$input\" | grep -c '^Host reply rejection'); case \"$n\" in {cases} esac"
    );
}

#[test]
#[cfg(unix)]
fn unreadable_reply_is_corrected_inside_the_turn_and_leaves_a_closed_trace() {
    let _guard = crate::assistant::chat_transport::test_request_guard();
    let (mut app, ctx) = studio("");
    by_corrections(
        &mut app,
        r#"0) printf '%s' 'private prose instead of the reply' ;; *) printf '%s' '{"message":"Quattro file","actions":[],"read":null}' ;;"#,
    );
    app.chat.conversations[0].draft = "allora facciamola con 4 file..".into();
    app.send_chat(&ctx);
    finish(&mut app, &ctx);
    assert!(app.chat.error.is_none(), "{:?}", app.chat.error);
    assert!(app.chat.failures.is_empty());
    assert!(app.chat_rejected_reply().is_none());
    let conversation = &app.chat.conversations[0];
    assert_eq!(conversation.messages.last().unwrap().text, "Quattro file");
    assert_eq!(conversation.usage.requests.len(), 2);
    assert_eq!(conversation.usage.rejected(), 1);
    let report = app.feedback_report(&ctx).metadata;
    assert_eq!(report["ai_usage"][0]["calls"][0]["reply_defect"], "prose");
    assert!(report["ai_usage"][0]["calls"][1]["reply_defect"].is_null());
    assert!(!report.to_string().contains("private"));
}

#[test]
#[cfg(unix)]
fn persistent_unreadable_reply_says_what_happened_and_keeps_the_text_in_memory_only() {
    use crate::app::localization::{set_locale, text_with, UiLocale};
    let _guard = crate::assistant::chat_transport::test_request_guard();
    let mut errors = Vec::new();
    for locale in [UiLocale::English, UiLocale::Italian] {
        let (mut app, ctx) = studio("");
        set_locale(&ctx, locale);
        by_corrections(&mut app, r#"*) printf 'private prose %s' "$n" ;;"#);
        app.chat.conversations[0].draft = "allora facciamola con 4 file..".into();
        app.send_chat(&ctx);
        finish(&mut app, &ctx);
        let error = app.chat.error.clone().unwrap();
        assert_eq!(
            error,
            text_with(
                &ctx,
                "chat.failure.invalid_reply_corrected",
                &[("count", "2".into())]
            )
        );
        assert!(!error.contains('{') && !error.contains("private"));
        assert!(app.has_chat_retry());
        assert_eq!(app.chat.conversations[0].usage.requests.len(), 3);
        // The operator can read what arrived; a report cannot.
        let shown = app.chat_rejected_reply().unwrap();
        assert_eq!(shown.text, "private prose 2");
        assert_eq!(
            shown.defect,
            crate::assistant::chat_failure::ReplyDefect::Prose
        );
        let report = app.feedback_report(&ctx).metadata;
        assert_eq!(report["ai_failures"][0]["category"], "invalid_reply");
        assert_eq!(report["ai_failures"][0]["reply_defect"], "prose");
        assert_eq!(report["ai_failures"][0]["rejected_replies"], 3);
        assert_eq!(report["ai_failures"][0]["requests"], 3);
        assert!(!report.to_string().contains("private"));
        // Another error replaces the view of the refused reply.
        app.chat.error = Some("something else".into());
        assert!(app.chat_rejected_reply().is_none());
        errors.push(error);
    }
    assert_ne!(errors[0], errors[1]);
}

#[test]
fn every_reply_defect_is_explained_in_both_languages() {
    use crate::app::localization::{set_locale, UiLocale};
    use crate::assistant::chat_failure::ReplyDefect::*;
    let ctx = eframe::egui::Context::default();
    for defect in [
        Empty,
        Prose,
        WrappedJson,
        BrokenJson,
        TruncatedJson,
        WrongShape,
        Rule,
        TooLarge,
    ] {
        let mut labels = Vec::new();
        for locale in [UiLocale::English, UiLocale::Italian] {
            set_locale(&ctx, locale);
            let label = super::text(&ctx, &defect.key());
            assert!(
                !label.starts_with("chat.") && !label.contains('{'),
                "{label}"
            );
            labels.push(label);
        }
        assert_ne!(labels[0], labels[1]);
    }
}

#[test]
#[cfg(unix)]
fn exhausted_context_explains_itself_and_offers_no_repeat() {
    let _guard = crate::assistant::chat_transport::test_request_guard();
    let (mut app, ctx) = studio("unused");
    app.chat.conversations[0].messages = long_history(127 * 1024);
    app.chat.conversations[0].draft = "hello".into();
    for index in 0..40 {
        app.doc.add(
            &format!("path{index}"),
            Geometry::Rectangle,
            [f64::from(index), 0.],
            [1., 1.],
        );
    }
    app.send_chat(&ctx);
    finish(&mut app, &ctx);
    assert_eq!(
        app.chat.error.as_deref(),
        Some(super::text(&ctx, "chat.failure.context_limit").as_str())
    );
    assert!(!app.has_chat_retry());
    assert_eq!(
        app.chat.failures.back().unwrap().category,
        TurnFailureCategory::ContextLimit
    );
}

#[test]
#[cfg(unix)]
fn applied_step_without_receipt_room_is_reported_as_done() {
    let _guard = crate::assistant::chat_transport::test_request_guard();
    let run = |history: usize| {
        let (mut app, ctx) = studio("");
        for index in 0..465 {
            app.doc.add(
                &format!("path{index}"),
                Geometry::Rectangle,
                [
                    f64::from(index % 40) * 7.123456,
                    f64::from(index / 40) * 5.654321,
                ],
                [3.3, 2.2],
            );
        }
        let ids: Vec<u64> = app.doc.objects.iter().map(|o| o.id).collect();
        app.preferences.assistant.chat.connections[0].arguments[3] = serde_json::json!({
            "message":"Moving","actions":[{"kind":"translate","object_ids":ids,"delta_mm":[1,0]}],"read":null
        })
        .to_string();
        app.preferences.assistant.chat.connections[0].arguments[1] =
            "input=$(cat); case \"$input\" in *'Host execution receipt:'*) printf '%s' '{\"message\":\"Done\",\"actions\":[],\"read\":null}' ;; *) printf '%s' \"$1\" ;; esac".into();
        app.chat.conversations[0].messages = long_history(history);
        app.chat.conversations[0].draft = "Move everything".into();
        let before = app.doc.clone();
        let undo = app.history.undo.len();
        app.send_chat(&ctx);
        finish(&mut app, &ctx);
        assert_ne!(app.doc, before);
        assert_eq!(app.history.undo.len(), undo + 1);
        assert!(app.chat.error.is_none(), "{:?}", app.chat.error);
        assert!(app.chat.failures.is_empty());
        let first = app.chat.conversations[0].usage.requests[0]
            .estimate
            .context_bytes;
        let last = app.chat.conversations[0].messages.last().unwrap().clone();
        (first, last, super::text(&ctx, "chat.context_full_applied"))
    };
    let (probe, last, closing) = run(0);
    assert_ne!(last.text, closing);
    let action = 465 * 4 + 768;
    let (_, last, closing) = run(128 * 1024 - probe - action);
    // A visible answer: receipts alone are folded into the activity disclosure.
    assert_eq!(last.role, ChatRole::Assistant);
    assert_eq!(last.text, closing);
}
