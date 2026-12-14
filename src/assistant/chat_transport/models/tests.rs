use super::*;

#[test]
fn catalog_identifiers_and_cursors_reject_bad_or_unbounded_values() {
    for id in ["", "   ", "bad\nmodel", "\0"] {
        assert!(identifier(id).is_err());
    }
    assert!(identifier(&"a".repeat(257)).is_err());
    let mut seen = HashSet::new();
    assert_eq!(
        cursor(Some(&json!("page-2")), &mut seen).unwrap(),
        Some("page-2".into())
    );
    assert!(cursor(Some(&json!("page-2")), &mut seen).is_err());
    let mut models = vec!["a".into(); MAX_MODELS];
    assert!(push(&mut models, "one-too-many").is_err());
}

#[test]
fn custom_cli_catalog_does_not_execute_arbitrary_arguments() {
    let _guard = super::super::test_request_guard();
    let mut connection = ChatConnection::codex();
    connection.kind = ConnectionKind::CustomCli;
    connection.executable = "must-never-be-started".into();
    let result = list_models(&connection, None, &Arc::new(AtomicBool::new(false)));
    assert!(result.unwrap_err().contains("does not declare"));
}

fn http_pages(pages: Vec<Value>) -> (String, std::thread::JoinHandle<Vec<String>>) {
    use std::net::TcpListener;
    let listener = TcpListener::bind("127.0.0.1:0").unwrap();
    let endpoint = format!("http://{}/v1", listener.local_addr().unwrap());
    listener.set_nonblocking(true).unwrap();
    let worker = std::thread::spawn(move || {
        let mut requests = Vec::new();
        for page in pages {
            let deadline = Instant::now() + Duration::from_secs(3);
            let mut stream = loop {
                if let Ok((stream, _)) = listener.accept() {
                    break stream;
                }
                assert!(Instant::now() < deadline, "Model page was never requested");
                std::thread::sleep(Duration::from_millis(5));
            };
            // macOS hands the listener's non-blocking mode to the accepted
            // socket: without this a read can fail before the request arrives.
            stream.set_nonblocking(false).unwrap();
            stream
                .set_read_timeout(Some(Duration::from_secs(2)))
                .unwrap();
            let mut raw = Vec::new();
            while !raw.ends_with(b"\r\n\r\n") && raw.len() < 8192 {
                let mut byte = [0];
                stream.read_exact(&mut byte).unwrap();
                raw.push(byte[0]);
            }
            requests.push(String::from_utf8(raw).unwrap());
            let body = page.to_string();
            write!(
                stream,
                "HTTP/1.1 200 OK\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{}",
                body.len(),
                body
            )
            .unwrap();
        }
        requests
    });
    (endpoint, worker)
}

#[test]
fn anthropic_catalog_reads_all_pages_and_encodes_the_cursor() {
    let _guard = super::super::test_request_guard();
    let (endpoint, server) = http_pages(vec![
        json!({"data":[{"id":"b"}],"has_more":true,"last_id":"next &page"}),
        json!({"data":[{"id":"a"},{"id":"b"}],"has_more":false}),
    ]);
    let mut connection = ChatConnection::claude();
    connection.kind = ConnectionKind::AnthropicCompatible;
    connection.endpoint = endpoint;
    assert_eq!(
        list_models(&connection, None, &Arc::new(AtomicBool::new(false))).unwrap(),
        vec!["a", "b"]
    );
    let requests = server.join().unwrap();
    assert!(requests[0].starts_with("GET /v1/models?limit=100 "));
    assert!(requests[1].contains("after_id=next%20%26page"));
    assert!(requests[0]
        .to_lowercase()
        .contains("anthropic-version: 2023-06-01"));
}

#[test]
fn pagination_failure_never_adopts_an_incomplete_catalog() {
    let _guard = super::super::test_request_guard();
    for pages in [
        vec![json!({"data":[{"id":"a"}],"has_more":true})],
        vec![json!({"data":[],"has_more":"yes"})],
        vec![json!({"data":[],"has_more":true,"last_id":"same"}); 2],
    ] {
        let (endpoint, server) = http_pages(pages);
        let mut connection = ChatConnection::claude();
        connection.kind = ConnectionKind::AnthropicCompatible;
        connection.endpoint = endpoint;
        assert!(list_models(&connection, None, &Arc::new(AtomicBool::new(false))).is_err());
        server.join().unwrap();
    }
}

#[test]
fn unknown_api_pagination_cannot_masquerade_as_a_complete_catalog() {
    let _guard = super::super::test_request_guard();
    let (endpoint, server) = http_pages(vec![json!({"data":[{"id":"partial"}],"has_more":true})]);
    let mut connection = ChatConnection::codex();
    connection.kind = ConnectionKind::OpenAiCompatible;
    connection.endpoint = endpoint;
    let error = list_models(&connection, None, &Arc::new(AtomicBool::new(false))).unwrap_err();
    assert!(error.contains("unsupported model catalog pagination"));
    server.join().unwrap();
}

#[cfg(unix)]
fn cli_fixture(body: &str, kind: ConnectionKind) -> (tempfile::TempDir, ChatConnection) {
    use std::os::unix::fs::PermissionsExt;
    let directory = tempfile::tempdir().unwrap();
    let executable = directory.path().join("catalog-fixture");
    std::fs::write(
        &executable,
        format!("#!/usr/bin/env python3\nimport sys,json,time,os\n{body}\n"),
    )
    .unwrap();
    std::fs::set_permissions(&executable, std::fs::Permissions::from_mode(0o700)).unwrap();
    let mut connection = ChatConnection::codex();
    connection.kind = kind;
    connection.executable = executable.to_string_lossy().into_owned();
    (directory, connection)
}

#[test]
#[cfg(unix)]
fn codex_catalog_requires_handshake_paginates_and_filters_hidden_models() {
    let _guard = super::super::test_request_guard();
    let (_directory, connection) = cli_fixture(
        r#"
assert sys.argv[1:]==['app-server','--listen','stdio://']
initialized=False
for line in sys.stdin:
 q=json.loads(line)
 if q['method']=='initialize':
  assert q['params']['clientInfo']['name']=='sparkline_catalog'
  print(json.dumps({'id':q['id'],'result':{}}),flush=True)
 elif q['method']=='initialized': initialized=True
 elif q['method']=='model/list':
  assert initialized
  after=q['params'].get('cursor')
  assert after in [None,'page-2']
  result={'data':[{'model':'b'},{'model':'hidden','hidden':True}],'nextCursor':'page-2'} if after is None else {'data':[{'model':'a'},{'model':'b'}],'nextCursor':None}
  print(json.dumps({'method':'unrelated-notification'}),flush=True)
  print(json.dumps({'id':q['id'],'result':result}),flush=True)
 else: raise Exception('Unexpected inference request')
"#,
        ConnectionKind::CodexCli,
    );
    assert_eq!(
        list_models(&connection, None, &Arc::new(AtomicBool::new(false))).unwrap(),
        vec!["a", "b"]
    );
}

#[test]
#[cfg(unix)]
fn claude_catalog_uses_control_initialization_and_returns_cli_aliases() {
    let _guard = super::super::test_request_guard();
    let (_directory, connection) = cli_fixture(
        r#"
assert '--strict-mcp-config' in sys.argv
assert sys.argv[sys.argv.index('--tools')+1]==''
q=json.loads(sys.stdin.readline())
assert q['type']=='control_request' and q['request']['subtype']=='initialize'
print(json.dumps({'type':'control_response','response':{'subtype':'success','request_id':'unrelated','response':{'models':[{'value':'wrong'}]}}}),flush=True)
print(json.dumps({'type':'control_response','response':{'subtype':'success','request_id':q['request_id'],'response':{'models':[{'value':'fable','resolvedModel':'resolved-id'},{'value':'sonnet'}]}}}),flush=True)
time.sleep(30)
"#,
        ConnectionKind::ClaudeCli,
    );
    assert_eq!(
        list_models(&connection, None, &Arc::new(AtomicBool::new(false))).unwrap(),
        vec!["fable", "sonnet"]
    );
}

#[test]
#[cfg(unix)]
fn malformed_oversized_and_early_exit_catalogs_fail_closed() {
    let _guard = super::super::test_request_guard();
    for body in [
        "print('not json',flush=True)",
        "sys.stdout.write('x'*1048577);sys.stdout.flush()",
        "sys.exit(0)",
        "print(json.dumps({'id':1,'error':{'message':'not supported'}}),flush=True)",
    ] {
        let (_directory, connection) = cli_fixture(body, ConnectionKind::CodexCli);
        assert!(list_models(&connection, None, &Arc::new(AtomicBool::new(false))).is_err());
    }
}

#[test]
#[cfg(unix)]
fn catalog_timeout_and_cancellation_reap_the_process_and_release_the_reader() {
    for cancelled in [false, true] {
        let directory = tempfile::tempdir().unwrap();
        let pid_file = directory.path().join("pid");
        let body = format!(
            "open({},'w').write(str(os.getpid()))\ntime.sleep(30)",
            serde_json::to_string(pid_file.to_str().unwrap()).unwrap()
        );
        let (_directory, connection) = cli_fixture(&body, ConnectionKind::CodexCli);
        let cancel = Arc::new(AtomicBool::new(false));
        let signal = cancel.clone();
        let trigger = std::thread::spawn(move || {
            if cancelled {
                std::thread::sleep(Duration::from_millis(80));
                signal.store(true, Ordering::Release);
            }
        });
        let start = Instant::now();
        let error = list_cli(&connection, &cancel, start + Duration::from_millis(250)).unwrap_err();
        trigger.join().unwrap();
        assert!(start.elapsed() < Duration::from_secs(2));
        assert!(error.contains(if cancelled { "cancelled" } else { "timed out" }));
        if let Ok(pid) = std::fs::read_to_string(&pid_file) {
            unsafe extern "C" {
                fn kill(pid: i32, signal: i32) -> i32;
            }
            assert_eq!(
                unsafe { kill(pid.parse().unwrap(), 0) },
                -1,
                "Catalog child was not reaped"
            );
        }
    }
}

#[test]
#[ignore = "Read-only catalog probe requires a locally authenticated Codex installation"]
fn installed_cli_catalogs_without_a_generation_request() {
    let mut connection = ChatConnection::codex();
    connection.executable = super::super::resolve_executable(&connection.executable)
        .to_string_lossy()
        .into_owned();
    let models = list_models(&connection, None, &Arc::new(AtomicBool::new(false))).unwrap();
    assert!(!models.is_empty());
    eprintln!("{:?}: {}", connection.kind, models.join(", "));
}
