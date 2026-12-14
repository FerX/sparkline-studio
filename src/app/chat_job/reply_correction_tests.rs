//! A reply the reader refuses is asked again a bounded number of times and never applied.
use super::*;
use crate::assistant::chat::{ChatRole, UNREADABLE_REPLY};
use crate::assistant::chat_failure::ReplyDefect;

const DONE: &str = r#"{"message":"Done","actions":[],"read":null}"#;

fn turn(history: Vec<ChatMessage>) -> (ChatTurn, Arc<std::sync::Mutex<TurnUsage>>) {
    let mut document = Document::default();
    document.add(
        "plate",
        crate::document::Geometry::Rectangle,
        [10., 10.],
        [40., 20.],
    );
    let usage = Arc::new(std::sync::Mutex::new(TurnUsage::default()));
    let turn = ChatTurn {
        task: Default::default(),
        usage: usage.clone(),
        prompt: "Make it four rows".into(),
        history,
        snapshot: ChatSnapshot {
            project_source: None,
            preferences: Default::default(),
            document,
            revision: 3,
            epoch: 1,
            invocation: 1,
            selected: vec![],
            references: Default::default(),
            preparation: Default::default(),
            materials: Default::default(),
            symbol_cache: None,
            images: Default::default(),
            attachments: Default::default(),
        },
        completed: Vec::new(),
    };
    (turn, usage)
}

/// What the transport hands over for a reply text: the reply, or the refusal with its text.
fn provider(text: &str) -> Result<ChatReply, ProviderFailure> {
    ChatReply::read(text.as_bytes()).map_err(|rejection| ProviderFailure::Rejected {
        message: rejection.message(),
        reply: RejectedReply::new(rejection, text.as_bytes()),
    })
}

struct Run {
    result: Result<ChatOutcome, String>,
    inputs: Vec<String>,
    usage: TurnUsage,
}

/// Answers each request with the next scripted text; `cancel_at` cancels the
/// turn while that request is being answered.
fn run(script: &[&str], history: Vec<ChatMessage>, cancel_at: Option<usize>) -> Run {
    let (turn, usage) = turn(history);
    let cancel = Arc::new(AtomicBool::new(false));
    let mut inputs = Vec::new();
    let result = run_exchange_with_hooks(
        ChatConnection::codex(),
        turn,
        &cancel,
        |_, input, _, _, _| {
            inputs.push(input.to_owned());
            if cancel_at == Some(inputs.len() - 1) {
                cancel.store(true, Ordering::Release);
            }
            provider(script.get(inputs.len() - 1).expect("an unexpected request"))
        },
        None,
        None,
        None,
    );
    let usage = usage.lock().unwrap().clone();
    Run {
        result,
        inputs,
        usage,
    }
}
fn defects(usage: &TurnUsage) -> Vec<Option<ReplyDefect>> {
    usage.requests.iter().map(|r| r.rejected).collect()
}

#[test]
fn refused_reply_goes_back_with_its_reason_and_only_the_readable_one_counts() {
    // A complete action inside a reply with one unknown field: nothing of it applies.
    let refused = r#"{"message":"Moving","actions":[{"kind":"translate","object_ids":[1],"delta_mm":[5,0]}],"read":null,"note":"extra"}"#;
    let run = run(&[refused, DONE], vec![], None);
    let outcome = run.result.unwrap();
    assert_eq!(outcome.reply.message, "Done");
    assert!(outcome.prepared.is_none());
    assert_eq!(run.inputs.len(), 2);
    // The turn text only grows: the first request is the prefix of the second.
    let block = run.inputs[1].strip_prefix(run.inputs[0].as_str()).unwrap();
    assert!(block.starts_with("\nHost reply rejection (nothing was applied):\n"));
    let sent: serde_json::Value = serde_json::from_str(block.split_once(":\n").unwrap().1).unwrap();
    assert_eq!(sent["defect"], "wrong_shape");
    assert_eq!(sent["rejected_reply_start"], refused);
    assert_eq!(sent["rejected_reply_cut"], false);
    assert!(sent["reader_error"].as_str().unwrap().contains("note"));
    assert_eq!(defects(&run.usage), [Some(ReplyDefect::WrongShape), None]);
}

#[test]
fn every_observed_form_is_corrected_the_same_way() {
    for (refused, defect) in [
        ("Certo, facciamola con 4 file.", ReplyDefect::Prose),
        (
            "```json\n{\"message\":\"Done\",\"actions\":[],\"read\":null}\n```",
            ReplyDefect::WrappedJson,
        ),
        (
            "{\"message\":\"Riga uno\nRiga due\",\"actions\":[],\"read\":null}",
            ReplyDefect::BrokenJson,
        ),
        (
            r#"{"message":"Done","actions":["#,
            ReplyDefect::TruncatedJson,
        ),
        (r#"{"message":"Done"}"#, ReplyDefect::WrongShape),
        ("", ReplyDefect::Empty),
    ] {
        let run = run(&[refused, DONE], vec![], None);
        assert_eq!(run.result.unwrap().reply.message, "Done", "{refused}");
        assert_eq!(defects(&run.usage), [Some(defect), None], "{refused}");
    }
}

#[test]
fn two_corrections_are_the_limit_for_one_turn() {
    let run = run(&["first", "second", "third", DONE], vec![], None);
    assert_eq!(run.result.err().unwrap(), UNREADABLE_REPLY);
    assert_eq!(run.inputs.len(), 3);
    assert_eq!(defects(&run.usage), [Some(ReplyDefect::Prose); 3]);
    // Both rejections stay in the turn text, in order.
    assert_eq!(run.inputs[2].matches("\nHost reply rejection").count(), 2);
    assert!(run.inputs[2].find("\"first\"").unwrap() < run.inputs[2].find("\"second\"").unwrap());
}

#[test]
fn the_limit_counts_the_turn_not_consecutive_replies() {
    let read =
        r#"{"message":"Reading","actions":[],"read":{"family":"summary","offset":0,"limit":1}}"#;
    let run = run(&["first", read, "second", "third", DONE], vec![], None);
    assert_eq!(run.result.err().unwrap(), UNREADABLE_REPLY);
    assert_eq!(run.inputs.len(), 4);
    assert_eq!(
        defects(&run.usage),
        [
            Some(ReplyDefect::Prose),
            None,
            Some(ReplyDefect::Prose),
            Some(ReplyDefect::Prose)
        ]
    );
}

#[test]
fn the_same_refused_reply_twice_ends_the_turn() {
    let run = run(&["same prose", "same prose", DONE], vec![], None);
    assert_eq!(run.result.err().unwrap(), UNREADABLE_REPLY);
    assert_eq!(run.inputs.len(), 2);
}

#[test]
fn a_cancelled_turn_asks_for_no_correction() {
    let run = run(&["prose", DONE], vec![], Some(0));
    assert!(run.result.is_err());
    assert_eq!(run.inputs.len(), 1);
    assert_eq!(defects(&run.usage), [Some(ReplyDefect::Prose)]);
}

#[test]
fn a_correction_that_does_not_fit_the_turn_is_not_asked() {
    let probe = run(&[DONE], vec![], None).inputs[0].len();
    let filler = |bytes: usize| {
        vec![ChatMessage {
            role: ChatRole::User,
            text: "x".repeat(bytes),
        }]
    };
    // The JSON around one history message; measured, not assumed.
    let wrapped = run(&[DONE], filler(1000), None).inputs[0].len() - probe - 1000;
    let room = |left: usize| filler(MAX_TRANSCRIPT_BYTES - probe - wrapped - left);
    let tight = run(&["prose", DONE], room(64), None);
    assert_eq!(tight.inputs[0].len(), MAX_TRANSCRIPT_BYTES - 64);
    assert_eq!(tight.result.err().unwrap(), UNREADABLE_REPLY);
    assert_eq!(tight.inputs.len(), 1);
    let roomy = run(&["prose", DONE], room(4096), None);
    assert_eq!(roomy.result.unwrap().reply.message, "Done");
}

#[test]
fn only_the_start_of_a_long_refused_reply_goes_back() {
    let long = format!("é{}", "a".repeat(3 * MAX_CORRECTION_REPLY_BYTES));
    let Err(ProviderFailure::Rejected { reply, .. }) = provider(&long) else {
        panic!("prose must be refused")
    };
    let block = reply_rejection_block(&reply);
    let sent: serde_json::Value = serde_json::from_str(block.split_once(":\n").unwrap().1).unwrap();
    let start = sent["rejected_reply_start"].as_str().unwrap();
    assert!(long.starts_with(start));
    assert!(start.len() <= MAX_CORRECTION_REPLY_BYTES && start.len() > 4000);
    assert_eq!(sent["rejected_reply_cut"], true);
    assert!(block.len() < 2 * MAX_CORRECTION_REPLY_BYTES);
}
