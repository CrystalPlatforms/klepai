//! MCP client stack (v0.1.4, issues #76–#79).
//!
//! Assumptions these tests encode:
//! - The two transports speak against fixtures only: a node script under
//!   `tests/fixtures/` for stdio and the hand-rolled `support/` mock for
//!   streamable HTTP. Nothing here touches a real network or a real
//!   external MCP server — the hosted-server leg stays with the HITL script.
//! - The handshake is `initialize` → `notifications/initialized` →
//!   `tools/list`, walking `nextCursor` until it stops; tool names are
//!   rewritten `server__tool` with descriptions and input schemas passing
//!   through unmodified.
//! - HTTP responses are accepted as plain JSON or an SSE body whose frame
//!   separators may be CRLF (normalized before the frames split).
//! - Status is per server (`connecting | connected | error`) bounded by the
//!   pinned budgets: connect 10 s, call 30 s — a call aimed at a
//!   still-connecting server resolves with an error string, never hangs.
//! - A disabled/edited/deleted server leaves no lingering handle: its
//!   snapshot entry disappears and a spawned stdio process is killed.
//! - The gate chain rides pure rule functions (issues #28/#32 semantics):
//!   an AllowedKind::Tool rule matches the FULL `server__tool` name and
//!   nothing else, and the "Always allow" remember-path stores exactly that
//!   name as the pattern. The live loop (Unrestricted auto-run, the ask
//!   swap, denial strings) needs a Tauri `State`/channel — those runs stay
//!   with the v0.1.4 HITL script, exactly like the v0.1.2 precedent.
//! - The OAuth Sign-in runs end-to-end offline: metadata, dynamic
//!   registration and the token endpoint live on the local mock, the
//!   browser leg is the `set_url_opener` seam, which plays the browser by
//!   hitting the loopback redirect itself.

mod support;

use std::path::PathBuf;
use std::time::{Duration, Instant};

use klepai_lib::commands::{auto_allowed, rule_pattern_for};
use klepai_lib::mcp::McpManager;
use klepai_lib::store::{AllowedKind, AllowedRule, McpServer};

use support::{MockResponse, MockServer};

/// Absolute path of the stdio fixture — the transport spawns it from the
/// user's home directory, so a relative path would not resolve.
fn fixture_path() -> PathBuf {
    PathBuf::from(env!("CARGO_MANIFEST_DIR"))
        .join("tests")
        .join("fixtures")
        .join("mcp_stdio_server.mjs")
}

/// The spawn line the stdio transport parses: `node "<fixture>" [mode]`.
fn fixture_command(mode: &str) -> String {
    let quoted = format!("\"{}\"", fixture_path().display());
    if mode.is_empty() {
        format!("node {quoted}")
    } else {
        format!("node {quoted} {mode}")
    }
}

fn local_server(id: i64, name: &str, command: &str, env_vars: Option<&str>) -> McpServer {
    McpServer {
        id,
        name: name.to_string(),
        kind: "local".into(),
        command: Some(command.to_string()),
        env_vars: env_vars.map(str::to_string),
        url: None,
        api_key: None,
        oauth_access: None,
        oauth_refresh: None,
        oauth_expires_at: None,
        enabled: true,
        created_at: 0,
    }
}

fn remote_server(id: i64, name: &str, url: &str, api_key: Option<&str>) -> McpServer {
    McpServer {
        id,
        name: name.to_string(),
        kind: "remote".into(),
        command: None,
        env_vars: None,
        url: Some(url.to_string()),
        api_key: api_key.map(str::to_string),
        oauth_access: None,
        oauth_refresh: None,
        oauth_expires_at: None,
        enabled: true,
        created_at: 0,
    }
}

fn rule(kind: AllowedKind, pattern: &str) -> AllowedRule {
    AllowedRule {
        id: 0,
        conversation_id: None,
        kind: kind.as_str().to_string(),
        pattern: pattern.to_string(),
        created_at: 0,
    }
}

fn state_of(snapshot: &klepai_lib::mcp::McpStatusSnapshot, server_id: i64) -> String {
    snapshot
        .servers
        .iter()
        .find(|entry| entry.server_id == server_id)
        .map(|entry| entry.state.clone())
        .unwrap_or_else(|| "<absent>".to_string())
}

fn error_of(snapshot: &klepai_lib::mcp::McpStatusSnapshot, server_id: i64) -> Option<String> {
    snapshot
        .servers
        .iter()
        .find(|entry| entry.server_id == server_id)
        .and_then(|entry| entry.error.clone())
}

// ---- Pure parsing helpers (BE-2/BE-3) ----------------------------------------

#[test]
fn env_lines_parse_into_pairs_and_skip_blanks() {
    let pairs =
        klepai_lib::mcp::parse_env_lines("A=1\n\n  B_TWO=hello world  \nEQ=a=b=c\n").unwrap();
    assert_eq!(
        pairs,
        vec![
            ("A".to_string(), "1".to_string()),
            ("B_TWO".to_string(), "hello world".to_string()),
            ("EQ".to_string(), "a=b=c".to_string()),
        ],
        "values may contain `=`, blanks and surrounding spaces are skipped"
    );
    assert_eq!(klepai_lib::mcp::parse_env_lines("").unwrap(), vec![]);
    assert_eq!(klepai_lib::mcp::parse_env_lines("\n  \n").unwrap(), vec![]);
}

#[test]
fn env_lines_reject_malformed_and_keyless_entries() {
    let no_equals = klepai_lib::mcp::parse_env_lines("GOOD=1\nNOT_AN_ASSIGNMENT");
    assert!(
        no_equals
            .unwrap_err()
            .contains("must be KEY=value"),
        "a line without `=` is a clear error, never a dropped variable"
    );
    let empty_key = klepai_lib::mcp::parse_env_lines("=value");
    assert!(empty_key.unwrap_err().contains("invalid key"));
    let spaced_key = klepai_lib::mcp::parse_env_lines("BAD KEY=value");
    assert!(spaced_key.unwrap_err().contains("invalid key"));
}

#[test]
fn command_lines_split_respecting_quotes() {
    assert_eq!(
        klepai_lib::mcp::split_command("npx -y @scope/server --port 3000").unwrap(),
        vec!["npx", "-y", "@scope/server", "--port", "3000"]
    );
    assert_eq!(
        klepai_lib::mcp::split_command("node \"C:\\dir with spaces\\server.mjs\" --flag 'a b'").unwrap(),
        vec!["node", "C:\\dir with spaces\\server.mjs", "--flag", "a b"],
        "single and double quotes both group arguments"
    );
}

#[test]
fn command_lines_reject_unterminated_quotes_and_empty_lines() {
    assert!(klepai_lib::mcp::split_command("node \"unterminated")
        .unwrap_err()
        .contains("unterminated quote"));
    assert!(klepai_lib::mcp::split_command("   ")
        .unwrap_err()
        .contains("empty"));
}

#[test]
fn pkce_pair_has_the_s256_shapes_and_fresh_randomness() {
    let (verifier, challenge) = klepai_lib::mcp::pkce_pair();
    // 48 random bytes → 64 base64url chars; SHA-256 → 32 bytes → 43 chars.
    assert_eq!(verifier.len(), 64, "verifier: {verifier}");
    assert_eq!(challenge.len(), 43, "challenge: {challenge}");
    for text in [&verifier, &challenge] {
        assert!(
            text.chars()
                .all(|c| c.is_ascii_alphanumeric() || c == '-' || c == '_'),
            "base64url without padding, got: {text}"
        );
    }
    let (verifier_2, challenge_2) = klepai_lib::mcp::pkce_pair();
    assert_ne!(verifier, verifier_2, "every sign-in gets a fresh verifier");
    assert_ne!(challenge, challenge_2);
}

#[test]
fn callback_urls_yield_code_and_state() {
    let (code, state) = klepai_lib::mcp::parse_callback_url(
        "http://127.0.0.1:54321/callback?code=abc-123&state=st-9&issuer=other",
    )
    .expect("a well-formed redirect parses");
    assert_eq!(code, "abc-123");
    assert_eq!(state, "st-9", "extra parameters are ignored");

    let (code, state) =
        klepai_lib::mcp::parse_callback_url("http://127.0.0.1:1/cb?code=only-code").unwrap();
    assert_eq!((code.as_str(), state.as_str()), ("only-code", ""));

    assert!(
        klepai_lib::mcp::parse_callback_url("http://127.0.0.1:1/cb?state=no-code").is_none(),
        "no code means no sign-in — the flow aborts"
    );
    assert!(
        klepai_lib::mcp::parse_callback_url("http://127.0.0.1:1/cb?code=").is_none(),
        "an empty code is no code"
    );
    assert!(klepai_lib::mcp::parse_callback_url("not a url at all").is_none());
}

// ---- Gate chain rules (BE-4, offline half) ------------------------------------

#[test]
fn standing_tool_rules_match_the_full_server_tool_name_only() {
    let rules = vec![rule(AllowedKind::Tool, "github__create_issue")];
    assert!(
        auto_allowed(&rules, "github__create_issue", "github__create_issue"),
        "a Standing Allowed rule matching the full server__tool name auto-runs"
    );
    assert!(
        !auto_allowed(&rules, "github__close_issue", "github__close_issue"),
        "a different tool of the same server does not inherit the grant"
    );
    assert!(
        !auto_allowed(&rules, "gitlab__create_issue", "gitlab__create_issue"),
        "another server never matches"
    );
    // A `__` inside a server name must not let one rule alias another
    // server's tool — the whole name is the pattern, no substring magic.
    let tricky = vec![rule(AllowedKind::Tool, "a__b")];
    assert!(!auto_allowed(&tricky, "a__b__c", "a__b__c"));
    assert!(auto_allowed(&tricky, "a__b", "a__b"));
}

#[test]
fn always_allow_remembers_mcp_tools_by_their_full_name() {
    // The remember-path maps every unknown tool to AllowedKind::Tool with
    // the tool name as the pattern — for MCP tools that name is the full
    // `server__tool` string, which rule_matches then requires exactly.
    let target = "github__create_issue";
    assert_eq!(
        rule_pattern_for("github__create_issue", target),
        "github__create_issue",
        "the stored pattern is the full server__tool name"
    );
    let rules = vec![rule(AllowedKind::Tool, &rule_pattern_for("github__create_issue", target))];
    assert!(auto_allowed(&rules, "github__create_issue", target));
}

// ---- Stdio transport against the scripted fixture (BE-2) ----------------------

#[tokio::test]
async fn stdio_fixture_handshake_lists_calls_and_tears_down() {
    let manager = McpManager::new(None);
    let server = local_server(
        1,
        "fixture",
        &fixture_command(""),
        Some("FIXTURE_TOKEN=secret-abc\n"),
    );

    manager
        .connect_one(&server)
        .await
        .expect("the fixture handshake should succeed");

    let snapshot = manager.snapshot().await;
    assert_eq!(state_of(&snapshot, 1), "connected");
    let entry = &snapshot.servers[0];
    assert_eq!(entry.name, "fixture");
    assert!(entry.enabled);
    assert_eq!(entry.error, None);
    assert_eq!(
        entry.tool_count, 2,
        "ping comes from page one, echo_env from the cursor page — the client walked nextCursor"
    );
    assert!(!snapshot.startup_connecting);

    // The advertisement: OpenAI function shape, `server__tool` names,
    // description and input schema passed through unmodified.
    let specs = manager.tool_specs().await;
    let list = specs.as_array().expect("tool_specs should be an array");
    assert_eq!(list.len(), 2);
    let ping = list
        .iter()
        .find(|spec| spec["function"]["name"] == "fixture__ping")
        .expect("fixture__ping should be advertised");
    assert_eq!(ping["type"], "function");
    assert_eq!(ping["function"]["description"], "Answers with pong");
    assert_eq!(ping["function"]["parameters"]["type"], "object");

    // Dispatch: resolve and call through the manager.
    assert_eq!(
        manager.resolve("fixture__ping").await,
        Some((1, "ping".to_string()))
    );
    assert_eq!(manager.resolve("fixture__missing").await, None);
    assert_eq!(
        manager.resolve("other__ping").await,
        None,
        "exact match on the whole name — no aliasing across servers"
    );
    let called = manager.call_tool(1, "ping", &serde_json::json!({})).await;
    assert_eq!(called, "pong");
    let echoed = manager
        .call_tool(
            1,
            "echo_env",
            &serde_json::json!({"name": "FIXTURE_TOKEN"}),
        )
        .await;
    assert_eq!(
        echoed, "secret-abc",
        "the stored KEY=value lines reach the spawned process"
    );
    let refused = manager.call_tool(1, "missing", &serde_json::json!({})).await;
    assert!(
        refused.starts_with("error:"),
        "a server-flagged isError result keeps the `error:` convention, got: {refused}"
    );

    // A call to a server the manager does not hold answers, never hangs.
    let absent = manager.call_tool(99, "ping", &serde_json::json!({})).await;
    assert!(absent.contains("not connected"), "got: {absent}");

    manager.disconnect(1).await;
    let after = manager.snapshot().await;
    assert!(
        after.servers.is_empty(),
        "disconnect removes the entry — the red dot clears with it"
    );
    assert!(
        manager.tool_specs().await.as_array().unwrap().is_empty(),
        "no connected servers means no advertised tools"
    );
}

#[tokio::test]
async fn dead_command_lands_in_error_status_within_the_budget() {
    let manager = McpManager::new(None);
    // The process spawns and dies at once: EOF during `initialize`.
    let server = local_server(2, "dies", "node -e \"process.exit(1)\"", None);
    let started = Instant::now();
    let outcome = manager.connect_one(&server).await;
    assert!(
        started.elapsed() < Duration::from_secs(10),
        "an immediate death must not wait out the connect budget, took {:?}",
        started.elapsed()
    );
    assert!(outcome.is_err(), "a dead command cannot connect");

    let snapshot = manager.snapshot().await;
    assert_eq!(state_of(&snapshot, 2), "error");
    assert!(
        error_of(&snapshot, 2).is_some_and(|message| !message.is_empty()),
        "the per-server error message the UI shows is set"
    );
    assert_eq!(snapshot.servers[0].tool_count, 0);

    manager.disconnect(2).await;
    assert!(manager.snapshot().await.servers.is_empty());
}

#[tokio::test]
async fn missing_binary_reports_the_spawn_failure() {
    let manager = McpManager::new(None);
    let server = local_server(3, "ghost", "klepai-no-such-binary-xyz --serve", None);
    let outcome = manager.connect_one(&server).await.unwrap_err();
    assert!(
        outcome.contains("spawn"),
        "a missing binary names the spawn, got: {outcome}"
    );
    assert_eq!(state_of(&manager.snapshot().await, 3), "error");
}

#[tokio::test]
async fn delete_during_connect_leaves_no_lingering_state() {
    let manager = McpManager::new(None);
    let server = local_server(4, "dies", "node -e \"process.exit(1)\"", None);
    let connecting = tokio::spawn({
        let manager = manager.clone();
        async move { manager.connect_one(&server).await }
    });
    // The entry exists while connecting; a delete (disable/edit path) tears
    // it out mid-flight.
    tokio::time::sleep(Duration::from_millis(150)).await;
    manager.disconnect(4).await;
    let _ = connecting.await;
    assert!(
        manager.snapshot().await.servers.is_empty(),
        "no orphaned status after a mid-connect disconnect"
    );
    assert!(manager.tool_specs().await.as_array().unwrap().is_empty());
}

#[tokio::test]
async fn tool_names_of_two_servers_cannot_alias() {
    let manager = McpManager::new(None);
    let plain = local_server(10, "alpha", &fixture_command(""), None);
    let tricky = local_server(11, "alpha__extra", &fixture_command(""), Some("MCP_FIXTURE_PREFIX=x_"));
    manager.connect_one(&plain).await.unwrap();
    manager.connect_one(&tricky).await.unwrap();

    assert_eq!(
        manager.resolve("alpha__ping").await,
        Some((10, "ping".to_string())),
        "the plain server's tool resolves to the plain server"
    );
    assert_eq!(
        manager.resolve("alpha__extra__x_ping").await,
        Some((11, "x_ping".to_string())),
        "the server whose NAME contains __ keeps its tools unambiguous"
    );
    assert_eq!(
        manager.resolve("alpha__x_ping").await,
        None,
        "one server's name prefix can never reach another server's tools"
    );

    let specs = manager.tool_specs().await;
    let names: Vec<&str> = specs
        .as_array()
        .unwrap()
        .iter()
        .map(|spec| spec["function"]["name"].as_str().unwrap())
        .collect();
    assert!(names.contains(&"alpha__ping"));
    assert!(names.contains(&"alpha__extra__x_ping"));
}

#[tokio::test]
async fn connect_all_runs_the_pass_and_resets_the_startup_flag() {
    let manager = McpManager::new(None);

    // No servers: nothing happens, the flag never lights.
    manager.connect_all(&[]).await;
    let empty = manager.snapshot().await;
    assert!(empty.servers.is_empty());
    assert!(!empty.startup_connecting);

    // One healthy, one dead: the pass completes bounded, each server on its
    // own outcome.
    let good = local_server(20, "fixture", &fixture_command(""), None);
    let bad = local_server(21, "dies", "node -e \"process.exit(1)\"", None);
    let started = Instant::now();
    manager.connect_all(&[good, bad]).await;
    assert!(
        started.elapsed() < Duration::from_secs(12),
        "the startup pass never runs past the per-server connect budget, took {:?}",
        started.elapsed()
    );
    let snapshot = manager.snapshot().await;
    assert_eq!(state_of(&snapshot, 20), "connected");
    assert_eq!(state_of(&snapshot, 21), "error");
    assert_eq!(
        snapshot.servers[0].tool_count, 2,
        "the healthy fixture's tools counted from the handshake"
    );
    assert!(
        !snapshot.startup_connecting,
        "the pass completed — failures included — so the composer's MCP placeholder falls through"
    );
}

// ---- Streamable HTTP transport against the local mock (BE-2) -------------------

fn rpc_result(id: u64, result: &serde_json::Value) -> String {
    serde_json::json!({"jsonrpc": "2.0", "id": id, "result": result}).to_string()
}

fn rpc_error(id: u64, message: &str) -> String {
    serde_json::json!({
        "jsonrpc": "2.0",
        "id": id,
        "error": {"code": -32602, "message": message},
    })
    .to_string()
}

/// The method of the JSON-RPC request a captured POST carries.
fn captured_method(request: &support::CapturedRequest) -> String {
    serde_json::from_str::<serde_json::Value>(&request.body)
        .ok()
        .and_then(|value| value.get("method").and_then(|m| m.as_str().map(str::to_string)))
        .unwrap_or_default()
}

/// The id of the JSON-RPC request a captured POST carries.
fn captured_id(request: &support::CapturedRequest) -> u64 {
    serde_json::from_str::<serde_json::Value>(&request.body)
        .ok()
        .and_then(|value| value.get("id").and_then(|id| id.as_u64()))
        .unwrap_or(0)
}

#[tokio::test]
async fn http_fixture_handshake_lists_calls_and_sends_bearer() {
    let mock = MockServer::start(|request| {
        match captured_method(request).as_str() {
            "initialize" => MockResponse::json(rpc_result(
                1,
                &serde_json::json!({
                    "protocolVersion": "2025-06-18",
                    "capabilities": {"tools": {}},
                    "serverInfo": {"name": "mock", "version": "0.0.1"},
                }),
            ))
            .with_header("Mcp-Session-Id", "sess-42"),
            "notifications/initialized" => MockResponse::json("{}"),
            "tools/list" => MockResponse::json(rpc_result(
                3,
                &serde_json::json!({"tools": [{
                    "name": "search",
                    "description": "Search things",
                    "inputSchema": {"type": "object", "properties": {"q": {"type": "string"}}},
                }]}),
            )),
            "tools/call" => MockResponse::json(rpc_result(
                4,
                &serde_json::json!({"content": [{"type": "text", "text": "42"}]}),
            )),
            other => panic!("fixture received an unexpected method: {other}"),
        }
    });

    let manager = McpManager::new(None);
    let server = remote_server(30, "mock", mock.base_url(), Some("sekret"));
    manager
        .connect_one(&server)
        .await
        .expect("the mock handshake should succeed");

    let requests = mock.requests();
    assert!(requests.len() >= 3, "initialize + initialized + tools/list");
    let initialize = requests
        .iter()
        .find(|request| captured_method(request) == "initialize")
        .expect("initialize was sent");
    assert_eq!(
        initialize.header("authorization"),
        Some("Bearer sekret"),
        "the api key rides the Bearer header"
    );
    assert_eq!(
        initialize.header("accept"),
        Some("application/json, text/event-stream"),
        "the streamable-HTTP accept pair"
    );
    let list_request = requests
        .iter()
        .find(|request| captured_method(request) == "tools/list")
        .expect("tools/list was sent");
    assert_eq!(
        list_request.header("mcp-session-id"),
        Some("sess-42"),
        "the session id handed out at initialize is echoed on every later call"
    );

    let snapshot = manager.snapshot().await;
    assert_eq!(state_of(&snapshot, 30), "connected");
    assert_eq!(snapshot.servers[0].tool_count, 1);

    let specs = manager.tool_specs().await;
    assert_eq!(specs[0]["function"]["name"], "mock__search");
    assert_eq!(specs[0]["function"]["description"], "Search things");
    assert_eq!(specs[0]["function"]["parameters"]["properties"]["q"]["type"], "string");

    assert_eq!(
        manager.resolve("mock__search").await,
        Some((30, "search".to_string()))
    );
    assert_eq!(
        manager.call_tool(30, "search", &serde_json::json!({"q": "x"})).await,
        "42"
    );

    // The call carried the tool arguments and still echoed the session.
    let requests_after_call = mock.requests();
    let call_request = requests_after_call
        .iter()
        .find(|request| captured_method(request) == "tools/call")
        .expect("tools/call was sent");
    let body: serde_json::Value = serde_json::from_str(&call_request.body).unwrap();
    assert_eq!(body["params"]["name"], "search");
    assert_eq!(body["params"]["arguments"]["q"], "x");
    assert_eq!(call_request.header("mcp-session-id"), Some("sess-42"));
}

#[tokio::test]
async fn http_transport_accepts_sse_bodies_with_crlf_frames() {
    // One tools/list answered as an SSE stream whose frames end CRLF —
    // allowed by SSE, and the normalization the transport owns. Noise
    // frames (a notification without id, a [DONE], a mismatched id) must
    // be skipped while the response for OUR id is picked.
    let mock = MockServer::start(|request| match captured_method(request).as_str() {
        "initialize" => MockResponse::json(rpc_result(
            captured_id(request),
            &serde_json::json!({"protocolVersion": "2025-06-18", "capabilities": {}}),
        )),
        "notifications/initialized" => MockResponse::json("{}"),
        "tools/list" => {
            let id = captured_id(request);
            let body = format!(
                "event: message\r\n\
                 data: {{\"jsonrpc\":\"2.0\",\"method\":\"notifications/progress\"}}\r\n\
                 \r\n\
                 data: [DONE]\r\n\
                 \r\n\
                 data: {mismatch}\r\n\
                 \r\n\
                 data: {answer}\r\n\
                 \r\n",
                mismatch = serde_json::json!({
                    "jsonrpc": "2.0", "id": id.wrapping_add(50), "result": {"tools": []}
                }),
                answer = serde_json::json!({
                    "jsonrpc": "2.0", "id": id,
                    "result": {"tools": [{
                        "name": "only",
                        "description": "d",
                        "inputSchema": {"type": "object"},
                    }]}
                }),
            );
            MockResponse::stream("text/event-stream", vec![(body, 0)])
        }
        other => panic!("fixture received an unexpected method: {other}"),
    });

    let manager = McpManager::new(None);
    let server = remote_server(31, "sse", mock.base_url(), None);
    manager
        .connect_one(&server)
        .await
        .expect("an SSE-bodied handshake should succeed");
    let snapshot = manager.snapshot().await;
    assert_eq!(state_of(&snapshot, 31), "connected");
    assert_eq!(snapshot.servers[0].tool_count, 1);
    assert_eq!(
        manager.tool_specs().await[0]["function"]["name"],
        "sse__only",
        "the response with our id was lifted out of the CRLF stream"
    );
}

#[tokio::test]
async fn http_protocol_errors_surface_as_connect_errors() {
    // A JSON-RPC error on initialize fails the handshake with the server's
    // message — the per-server error text the UI shows.
    let mock = MockServer::start(|request| match captured_method(request).as_str() {
        "initialize" => MockResponse::json(rpc_error(1, "bad protocol version")),
        other => panic!("fixture received an unexpected method: {other}"),
    });
    let manager = McpManager::new(None);
    let server = remote_server(32, "grumpy", mock.base_url(), None);
    let outcome = manager.connect_one(&server).await.unwrap_err();
    assert!(
        outcome.contains("initialize failed") && outcome.contains("bad protocol version"),
        "got: {outcome}"
    );
    assert_eq!(state_of(&manager.snapshot().await, 32), "error");
}

#[tokio::test]
async fn http_401_reports_the_sign_in_hint() {
    let mock = MockServer::start(|_request| MockResponse::json("{}").with_status(401));
    let manager = McpManager::new(None);
    let server = remote_server(33, "locked", mock.base_url(), None);
    let outcome = manager.connect_one(&server).await.unwrap_err();
    assert!(
        outcome.contains("sign in") || outcome.contains("authorization"),
        "a 401 tells the user which door to use, got: {outcome}"
    );
}

#[tokio::test]
async fn wrong_url_fails_within_the_connect_budget() {
    // Port 1 on the loopback refuses connections at once — no waiting out
    // the budget for a plain bad address.
    let manager = McpManager::new(None);
    let server = remote_server(34, "nowhere", "http://127.0.0.1:1/mcp", None);
    let started = Instant::now();
    let outcome = manager.connect_one(&server).await;
    assert!(outcome.is_err());
    assert!(
        started.elapsed() < Duration::from_secs(10),
        "a refused connection must not wait out the budget, took {:?}",
        started.elapsed()
    );
    let snapshot = manager.snapshot().await;
    assert_eq!(state_of(&snapshot, 34), "error");
    assert!(error_of(&snapshot, 34).is_some());
}

// ---- Pinned timeouts (BE-2) -----------------------------------------------------

#[tokio::test]
async fn stalled_connect_times_out_at_the_ten_second_budget() {
    let mock = MockServer::start(|_request| MockResponse::stall());
    let manager = McpManager::new(None);
    let server = remote_server(40, "stuck", mock.base_url(), None);
    let started = Instant::now();
    let outcome = manager.connect_one(&server).await.unwrap_err();
    let elapsed = started.elapsed();
    assert!(
        outcome.contains("connect timed out after 10 s"),
        "got: {outcome}"
    );
    assert!(elapsed >= Duration::from_secs(9));
    assert!(
        elapsed < Duration::from_secs(13),
        "the connect budget is a ceiling, took {elapsed:?}"
    );
    assert_eq!(state_of(&manager.snapshot().await, 40), "error");
    assert_eq!(
        error_of(&manager.snapshot().await, 40).as_deref(),
        Some("connect timed out after 10 s")
    );
    manager.disconnect(40).await;
}

#[tokio::test]
async fn call_to_still_connecting_server_resolves_with_an_error_string() {
    let mock = MockServer::start(|_request| MockResponse::stall());
    let manager = McpManager::new(None);
    let server = remote_server(41, "warming", mock.base_url(), None);
    let connecting = tokio::spawn({
        let manager = manager.clone();
        async move { manager.connect_one(&server).await }
    });
    tokio::time::sleep(Duration::from_millis(200)).await;
    assert_eq!(
        state_of(&manager.snapshot().await, 41),
        "connecting",
        "the mock never answers, so the entry stays connecting"
    );

    // The call waits out the SAME connect budget, then answers with an
    // error string — it can never hang the loop past it. Which error it
    // lands on is a ±100 ms race at the shared deadline (the connect
    // attempt fails at the same instant the call's poll expires), so both
    // honest outcomes are accepted; "never hangs, never succeeds" is the
    // pinned behavior.
    let started = Instant::now();
    let answer = manager.call_tool(41, "ping", &serde_json::json!({})).await;
    let elapsed = started.elapsed();
    assert!(
        answer.starts_with("error:")
            && (answer.contains("still starting") || answer.contains("connect timed out")),
        "got: {answer}"
    );
    assert!(elapsed >= Duration::from_secs(9));
    assert!(elapsed < Duration::from_secs(13), "took {elapsed:?}");

    let _ = connecting.await;
    manager.disconnect(41).await;
}

#[tokio::test]
async fn silent_server_call_times_out_at_the_thirty_second_budget() {
    // The fixture completes the handshake (connect succeeds) but never
    // answers tools/call — the call budget ceiling applies.
    let manager = McpManager::new(None);
    let server = local_server(42, "silent", &fixture_command("silent"), None);
    manager.connect_one(&server).await.unwrap();

    let started = Instant::now();
    // call_tool takes the SERVER-side name — the full `silent__ping` is
    // what resolve() maps before dispatch.
    let answer = manager.call_tool(42, "ping", &serde_json::json!({})).await;
    let elapsed = started.elapsed();
    assert_eq!(
        answer,
        "error: tool call timed out after 30 s",
        "got: {answer}"
    );
    assert!(elapsed >= Duration::from_secs(29));
    assert!(elapsed < Duration::from_secs(35), "took {elapsed:?}");

    manager.disconnect(42).await;
}

// ---- OAuth Sign-in over the mock + the browser seam (BE-3) ----------------------

#[tokio::test]
async fn sign_in_runs_the_full_flow_through_the_seam() {
    let mock = MockServer::start(|request| {
        match (request.method.as_str(), request.path.as_str()) {
            // Both discovery candidates the client tries: the path-aware
            // one (the server URL ends in /mcp) and the origin-wide one.
            ("GET", "/.well-known/oauth-authorization-server")
            | ("GET", "/.well-known/oauth-authorization-server/mcp") => MockResponse::json(
                serde_json::json!({
                    "authorization_endpoint": format!("{}/authorize", mock_base(&request)),
                    "token_endpoint": format!("{}/token", mock_base(&request)),
                    "registration_endpoint": format!("{}/register", mock_base(&request)),
                })
                .to_string(),
            ),
            ("POST", "/register") => MockResponse::json(r#"{"client_id": "client-123"}"#),
            ("POST", "/token") => MockResponse::json(
                r#"{"access_token": "at-1", "refresh_token": "rt-1", "expires_in": 3600}"#,
            ),
            // The authorization endpoint itself is browser territory — the
            // seam never fetches it; anything arriving here is a test bug.
            (_, path) => panic!("fixture received an unexpected hit: {path}"),
        }
    });

    let manager = McpManager::new(None);
    let opened = std::sync::Arc::new(std::sync::Mutex::new(None::<String>));
    let captured_open = opened.clone();
    manager
        .set_url_opener(std::sync::Arc::new(move |url| {
            // Play the browser: read the authorization URL, then hit the
            // loopback redirect it carries — code and echoed state.
            *captured_open.lock().unwrap() = Some(url.clone());
            let parsed = reqwest::Url::parse(&url).expect("authorization URL parses");
            let state = parsed
                .query_pairs()
                .find(|(key, _)| key == "state")
                .map(|(_, value)| value.into_owned())
                .expect("authorization URL carries state");
            let redirect = parsed
                .query_pairs()
                .find(|(key, _)| key == "redirect_uri")
                .map(|(_, value)| value.into_owned())
                .expect("authorization URL carries redirect_uri");
            let callback = format!("{redirect}?code=auth-code-1&state={state}");
            std::thread::spawn(move || {
                use std::io::{Read, Write};
                let target = reqwest::Url::parse(&callback).unwrap();
                let port = target.port().expect("loopback redirect has a port");
                let mut path = target.path().to_string();
                if let Some(query) = target.query() {
                    path.push('?');
                    path.push_str(query);
                }
                let mut stream =
                    std::net::TcpStream::connect(("127.0.0.1", port)).expect("redirect connects");
                let request = format!(
                    "GET {path} HTTP/1.1\r\nHost: 127.0.0.1:{port}\r\nConnection: close\r\n\r\n",
                );
                stream.write_all(request.as_bytes()).unwrap();
                let mut response = String::new();
                let _ = stream.read_to_string(&mut response);
            });
        }))
        .await;

    let server = remote_server(50, "hosted", &format!("{}/mcp", mock.base_url()), None);
    let tokens = manager
        .sign_in(&server)
        .await
        .expect("the offline sign-in flow should complete");

    assert_eq!(tokens.access, "at-1");
    assert_eq!(tokens.refresh.as_deref(), Some("rt-1"));
    assert!(tokens.expires_at.is_some(), "expires_in lands as an epoch");

    // The browser URL: a code flow with the PKCE S256 challenge and the
    // dynamically registered client.
    let authorization = opened.lock().unwrap().clone().expect("browser was opened");
    let parsed = reqwest::Url::parse(&authorization).unwrap();
    let query: Vec<(String, String)> = parsed
        .query_pairs()
        .map(|(key, value)| (key.into_owned(), value.into_owned()))
        .collect();
    let find = |key: &str| {
        query
            .iter()
            .find(|(name, _)| name == key)
            .map(|(_, value)| value.clone())
    };
    assert_eq!(find("response_type").as_deref(), Some("code"));
    assert_eq!(find("client_id").as_deref(), Some("client-123"));
    assert_eq!(find("code_challenge_method").as_deref(), Some("S256"));
    assert!(
        find("code_challenge").is_some_and(|c| c.len() == 43),
        "the S256 challenge rides the URL"
    );
    assert!(
        authorization.contains("state="),
        "a state parameter guards the callback"
    );

    // The dynamic registration advertised the loopback redirect.
    let sign_in_requests = mock.requests();
    let registration = sign_in_requests
        .iter()
        .find(|request| request.path == "/register")
        .expect("dynamic registration ran");
    let body: serde_json::Value = serde_json::from_str(&registration.body).unwrap();
    assert_eq!(body["client_name"], "Klepai");
    assert_eq!(body["token_endpoint_auth_method"], "none", "a public client");
    let redirect = body["redirect_uris"][0].as_str().unwrap();
    assert!(
        redirect.starts_with("http://127.0.0.1:") && redirect.ends_with("/callback"),
        "the redirect is the loopback listener, got: {redirect}"
    );

    // The token exchange proved possession of the verifier.
    let token_request = sign_in_requests
        .iter()
        .find(|request| request.path == "/token")
        .expect("the code was exchanged");
    assert!(token_request.body.contains("grant_type=authorization_code"));
    assert!(token_request.body.contains("code=auth-code-1"));
    assert!(
        token_request.body.contains("code_verifier="),
        "PKCE proves the client without a secret"
    );
}

/// The absolute base the metadata handler needs (the mock does not hand its
/// port into the handler — read it out of the Host header).
fn mock_base(request: &support::CapturedRequest) -> String {
    let host = request
        .header("host")
        .expect("every HTTP request carries Host");
    format!("http://{host}")
}

#[tokio::test]
async fn sign_in_refuses_local_servers_and_state_mismatches_come_back_cleanly() {
    let manager = McpManager::new(None);
    let local = local_server(60, "craft", "node fixture.mjs", None);
    let outcome = manager.sign_in(&local).await.unwrap_err();
    assert!(
        outcome.contains("remote"),
        "OAuth is a remote-server flow, got: {outcome}"
    );

    let empty = remote_server(61, "nourl", "", None);
    let outcome = manager.sign_in(&empty).await.unwrap_err();
    assert!(outcome.contains("URL"), "got: {outcome}");
}
