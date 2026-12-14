use super::*;
use crate::document::{Document, Geometry};

fn document() -> Document {
    let mut document = Document::default();
    for n in 0..5 {
        document.add(
            &format!("Cerchio {n}"),
            if n % 2 == 0 {
                Geometry::Ellipse
            } else {
                Geometry::Rectangle
            },
            [n as f64 * 10., 0.],
            [4., 4.],
        );
    }
    document
}

fn snapshot(document: &Document) -> ReadSnapshot<'_> {
    ReadSnapshot {
        document,
        revision: 3,
        selected: &[],
    }
}

fn rpc(value: Value, document: &Document, calls: &mut usize) -> Option<Value> {
    respond(
        &serde_json::to_vec(&value).unwrap(),
        snapshot(document),
        &AtomicBool::new(false),
        calls,
    )
}

fn call(name: &str, arguments: Value, document: &Document, calls: &mut usize) -> Value {
    rpc(
        json!({"jsonrpc":"2.0","id":9,"method":"tools/call","params":{"name":name,"arguments":arguments}}),
        document,
        calls,
    )
    .unwrap()["result"]
        .clone()
}

#[test]
fn protocol_lists_only_pure_read_tools_and_ignores_notifications() {
    let document = document();
    let mut calls = 0;
    let init = rpc(
        json!({"jsonrpc":"2.0","id":1,"method":"initialize","params":{"protocolVersion":"2025-03-26"}}),
        &document,
        &mut calls,
    )
    .unwrap();
    assert_eq!(init["result"]["protocolVersion"], "2025-03-26");
    assert_eq!(init["result"]["serverInfo"]["name"], "sparkline");
    assert!(rpc(
        json!({"jsonrpc":"2.0","method":"notifications/initialized"}),
        &document,
        &mut calls
    )
    .is_none());
    let tools = rpc(
        json!({"jsonrpc":"2.0","id":2,"method":"tools/list"}),
        &document,
        &mut calls,
    )
    .unwrap();
    let names: Vec<_> = tools["result"]["tools"]
        .as_array()
        .unwrap()
        .iter()
        .map(|t| t["name"].as_str().unwrap().to_owned())
        .collect();
    assert_eq!(
        names,
        [
            "document_index",
            "summary",
            "object_list",
            "artwork",
            "measurements",
            "group_members",
            "distance"
        ]
    );
    for tool in tools["result"]["tools"].as_array().unwrap() {
        assert_eq!(tool["annotations"]["readOnlyHint"], true);
    }
    let unknown = rpc(
        json!({"jsonrpc":"2.0","id":3,"method":"resources/list"}),
        &document,
        &mut calls,
    )
    .unwrap();
    assert_eq!(unknown["error"]["code"], -32601);
    let garbage = respond(
        b"not json",
        snapshot(&document),
        &AtomicBool::new(false),
        &mut calls,
    );
    assert_eq!(garbage.unwrap()["error"]["code"], -32700);
    assert_eq!(calls, 0);
}

#[test]
fn tool_results_equal_the_json_read_of_the_same_snapshot() {
    let document = document();
    let mut calls = 0;
    let result = call(
        "object_list",
        json!({"target":{"kind":"ellipse"},"limit":2}),
        &document,
        &mut calls,
    );
    assert_eq!(result["isError"], false);
    let text: Value = serde_json::from_str(result["content"][0]["text"].as_str().unwrap()).unwrap();
    let direct = compact_read::capture(
        snapshot(&document),
        &serde_json::from_value(
            json!({"family":"object_list","target":{"kind":"ellipse"},"offset":0,"limit":2}),
        )
        .unwrap(),
        &AtomicBool::new(false),
    )
    .unwrap();
    assert_eq!(text, direct);
    assert_eq!(text["total"], 3);
    assert_eq!(text["revision"], 3);
    let details = call(
        "artwork",
        json!({"target":{"object_ids":[1]}}),
        &document,
        &mut calls,
    );
    assert!(details["content"][0]["text"]
        .as_str()
        .unwrap()
        .contains("placement_to_owner"));
}

#[test]
fn schema_loading_reads_unknown_arguments_and_excess_calls_are_refused() {
    let document = document();
    let mut calls = 0;
    for name in ["nodes", "effects", "capabilities", "workspace", "scene"] {
        assert_eq!(
            call(name, json!({}), &document, &mut calls)["isError"],
            true
        );
    }
    let bad = call(
        "object_list",
        json!({"query":"kind:ellipse"}),
        &document,
        &mut calls,
    );
    assert_eq!(bad["isError"], true);
    let missing = call(
        "summary",
        json!({"target":{"job_id":99}}),
        &document,
        &mut calls,
    );
    assert_eq!(missing["isError"], true);
    while calls < MAX_TOOL_CALLS {
        assert_eq!(
            call("document_index", json!({}), &document, &mut calls)["isError"],
            false
        );
    }
    let over = call("document_index", json!({}), &document, &mut calls);
    assert_eq!(over["isError"], true);
    assert!(over["content"][0]["text"]
        .as_str()
        .unwrap()
        .contains("Read limit"));
}

#[test]
fn relay_authenticates_forwards_and_the_door_closes_with_the_call() {
    let document = document();
    let directory = tempfile::tempdir().unwrap();
    let cancel = AtomicBool::new(false);
    let ticket = with_door(snapshot(&document), directory.path(), &cancel, |door| {
        let door = door.expect("door opens");
        assert_eq!(door.relay_args()[0], RELAY_FLAG);
        let input = concat!(
            "{\"jsonrpc\":\"2.0\",\"id\":1,\"method\":\"initialize\",\"params\":{}}\n",
            "{\"jsonrpc\":\"2.0\",\"method\":\"notifications/initialized\"}\n",
            "{\"jsonrpc\":\"2.0\",\"id\":2,\"method\":\"tools/call\",\"params\":{\"name\":\"document_index\",\"arguments\":{}}}\n"
        );
        let mut output = Vec::new();
        relay(&door.ticket, input.as_bytes(), &mut output).unwrap();
        let lines: Vec<Value> = String::from_utf8(output)
            .unwrap()
            .lines()
            .map(|l| serde_json::from_str(l).unwrap())
            .collect();
        assert_eq!(lines.len(), 2);
        assert_eq!(lines[1]["id"], 2);
        assert!(lines[1]["result"]["content"][0]["text"]
            .as_str()
            .unwrap()
            .contains("\"object_count\":5"));
        door.ticket.clone()
    });
    // The ticket is removed and the port refuses once the call has returned.
    assert!(!ticket.exists());
}

#[test]
fn a_wrong_token_receives_nothing() {
    let document = document();
    let directory = tempfile::tempdir().unwrap();
    let cancel = AtomicBool::new(false);
    with_door(snapshot(&document), directory.path(), &cancel, |door| {
        let door = door.unwrap();
        let text = std::fs::read_to_string(&door.ticket).unwrap();
        let port: u16 = text.lines().next().unwrap().parse().unwrap();
        let forged = directory.path().join("forged");
        std::fs::write(&forged, format!("{port}\n{}\n", "0".repeat(64))).unwrap();
        let mut output = Vec::new();
        relay(
            &forged,
            "{\"jsonrpc\":\"2.0\",\"id\":1,\"method\":\"ping\"}\n".as_bytes(),
            &mut output,
        )
        .unwrap();
        assert!(output.is_empty());
    });
}

#[test]
fn claude_names_every_tool_with_the_server_prefix() {
    let names = DoorEndpoint::claude_tool_names();
    assert_eq!(names.split(',').count(), TOOLS.len());
    assert!(names.starts_with("mcp__sparkline__document_index,"));
}
