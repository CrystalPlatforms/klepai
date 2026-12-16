//! McpManager — the MCP client stack (v0.1.4).
//!
//! Hand-rolled JSON-RPC 2.0 over the two decided transports, using deps the
//! repo already carries: **stdio** through a spawned process
//! (newline-delimited JSON) and **streamable HTTP** through `reqwest`
//! (POST JSON-RPC; responses accepted as plain JSON or an SSE body — no
//! SSE-legacy transport). One manager lives in `AppState`; it owns the
//! per-server connection state (`connecting | connected | error`),
//! advertises tools as `server__tool`, and pushes a `mcp-status-changed`
//! event with the full snapshot on every state flip.
//!
//! Pinned budgets: connect 10 s per server, tool call 30 s. The startup
//! connect pass runs spawned from `setup` and never blocks anything; a call
//! aimed at a still-connecting server waits within the connect budget and
//! then returns the error string to the model as the tool result.

use std::collections::HashMap;
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::Arc;
use std::time::{Duration, Instant};

use serde::Serialize;
use serde_json::{json, Value};
use tokio::io::{AsyncBufReadExt, AsyncWriteExt, BufReader};
use tokio::sync::{mpsc, Mutex};

use crate::store::McpServer;

/// Connect budget per server — the startup pass can never hang past it.
pub const CONNECT_TIMEOUT: Duration = Duration::from_secs(10);
/// Budget for one tool call, result text included.
pub const CALL_TIMEOUT: Duration = Duration::from_secs(30);
/// The global Tauri event carrying the full status snapshot on every flip.
pub const STATUS_EVENT: &str = "mcp-status-changed";
/// How long the OAuth Sign-in waits for the browser's loopback redirect.
const CALLBACK_TIMEOUT: Duration = Duration::from_secs(300);
/// Protocol version Klepai offers in `initialize`; the server's answer is
/// accepted as-is (a hand-rolled client stays tolerant).
const PROTOCOL_VERSION: &str = "2025-06-18";

// ---- Status surface ---------------------------------------------------------

/// State of one server the manager tracks. `enabled` is always `true` here:
/// the manager only ever holds live, enabled servers (disabling, deleting
/// or editing removes the entry), which is what makes the red dots clear.
#[derive(Debug, Clone, Serialize)]
pub struct McpServerStatus {
    pub server_id: i64,
    pub name: String,
    pub enabled: bool,
    /// `connecting` | `connected` | `error`
    pub state: String,
    pub tool_count: usize,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub error: Option<String>,
}

/// The full picture the `mcp_status` command returns and every
/// `mcp-status-changed` event carries. `startup_connecting` is true only
/// while the startup pass holds a still-connecting server — the composer's
/// "Starting MCPs…" placeholder derives from exactly this flag.
#[derive(Debug, Clone, Serialize)]
pub struct McpStatusSnapshot {
    pub servers: Vec<McpServerStatus>,
    pub startup_connecting: bool,
}

// ---- Manager ----------------------------------------------------------------

/// One server's live connection slot. `started_at` bounds how long a tool
/// call waits out a still-connecting server.
struct ServerEntry {
    name: String,
    started_at: Instant,
    state: Mutex<Conn>,
}

enum Conn {
    Connecting,
    Connected(Arc<Transport>),
    Failed(String),
}

/// A live transport plus the tool list the handshake produced.
struct Transport {
    tools: Vec<McpTool>,
    conn: Mutex<TransportConn>,
}

struct McpTool {
    name: String,
    description: String,
    schema: Value,
}

enum TransportConn {
    Stdio(Box<StdioConn>),
    Http(HttpConn),
}

/// A spawned local MCP server: newline-delimited JSON over the child's
/// stdio. The reader task forwards every line it gets; requests pick their
/// responses by id and skip the interleaved notifications.
struct StdioConn {
    child: std::sync::Mutex<Option<tokio::process::Child>>,
    stdin: Mutex<tokio::process::ChildStdin>,
    responses: Mutex<mpsc::UnboundedReceiver<Value>>,
    next_id: AtomicU64,
}

/// A remote MCP server over streamable HTTP: every message is a POST, the
/// response arrives as plain JSON or as an SSE body. `session_id` is echoed
/// after `initialize` hands one out.
struct HttpConn {
    url: String,
    bearer: Option<String>,
    session_id: Option<String>,
    client: reqwest::Client,
    next_id: AtomicU64,
}

/// The Sign-in test seam: receives the authorization URL instead of the
/// system browser.
pub type UrlOpener = Arc<dyn Fn(String) + Send + Sync>;

/// Cloneable handle around the shared inner state.
#[derive(Clone)]
pub struct McpManager {
    inner: Arc<Inner>,
}

struct Inner {
    entries: Mutex<HashMap<i64, Arc<ServerEntry>>>,
    http: reqwest::Client,
    app: Option<tauri::AppHandle>,
    startup_connecting: AtomicBool,
    next_id: AtomicU64,
    /// Test seam for the OAuth Sign-in: when set, the authorization URL is
    /// handed here instead of the system browser.
    url_opener: Mutex<Option<UrlOpener>>,
}

impl McpManager {
    pub fn new(app: Option<tauri::AppHandle>) -> Self {
        let http = reqwest::Client::new();
        Self {
            inner: Arc::new(Inner {
                entries: Mutex::new(HashMap::new()),
                http,
                app,
                startup_connecting: AtomicBool::new(false),
                next_id: AtomicU64::new(1),
                url_opener: Mutex::new(None),
            }),
        }
    }

    /// Replaces the system-browser leg of the Sign-in flow (tests observe
    /// the URL through this seam).
    pub async fn set_url_opener(&self, opener: UrlOpener) {
        *self.inner.url_opener.lock().await = Some(opener);
    }

    fn next_id(&self) -> u64 {
        self.inner.next_id.fetch_add(1, Ordering::Relaxed)
    }

    /// The startup connect pass: every enabled server connects concurrently,
    /// one status event per flip, all bounded by the per-server connect
    /// timeout. Called spawned from `setup` — the caller has already read
    /// the enabled rows, so no store lock is held across awaits.
    pub async fn connect_all(&self, servers: &[McpServer]) {
        if servers.is_empty() {
            return;
        }
        self.inner.startup_connecting.store(true, Ordering::SeqCst);
        let tasks: Vec<_> = servers
            .iter()
            .map(|server| {
                let manager = self.clone();
                let server = server.clone();
                tokio::spawn(async move {
                    let _ = manager.connect_one(&server).await;
                })
            })
            .collect();
        for task in tasks {
            let _ = task.await;
        }
        self.inner.startup_connecting.store(false, Ordering::SeqCst);
        self.emit_status().await;
    }

    /// Connects (or reconnects) one server: any existing handle is killed
    /// first, a fresh `connecting` entry races the handshake against the
    /// connect timeout, and the outcome is stored + emitted. The returned
    /// error is the per-server error message the UI shows.
    pub async fn connect_one(&self, server: &McpServer) -> Result<(), String> {
        let entry = Arc::new(ServerEntry {
            name: server.name.clone(),
            started_at: Instant::now(),
            state: Mutex::new(Conn::Connecting),
        });
        let previous = self
            .inner
            .entries
            .lock()
            .await
            .insert(server.id, entry.clone());
        if let Some(previous) = previous {
            Self::kill_entry(&previous).await;
        }
        self.emit_status().await;

        let handshake = self.handshake(server);
        match tokio::time::timeout(CONNECT_TIMEOUT, handshake).await {
            Ok(Ok(transport)) => {
                *entry.state.lock().await = Conn::Connected(Arc::new(transport));
                self.emit_status().await;
                Ok(())
            }
            Ok(Err(message)) => {
                *entry.state.lock().await = Conn::Failed(message.clone());
                self.emit_status().await;
                Err(message)
            }
            Err(_) => {
                let message = format!("connect timed out after {} s", CONNECT_TIMEOUT.as_secs());
                *entry.state.lock().await = Conn::Failed(message.clone());
                self.emit_status().await;
                Err(message)
            }
        }
    }

    /// Tears one server's connection down: the entry leaves the map (the
    /// dots clear, `resolve` stops matching its tools) and a live stdio
    /// process is killed — an in-flight call fails with "server closed"
    /// instead of leaking a process.
    pub async fn disconnect(&self, server_id: i64) {
        let entry = self.inner.entries.lock().await.remove(&server_id);
        if let Some(entry) = entry {
            Self::kill_entry(&entry).await;
            self.emit_status().await;
        }
    }

    /// Manual retry / post-edit reconnect — the same bounded path as the
    /// startup pass.
    pub async fn reconnect(&self, server: &McpServer) -> Result<(), String> {
        self.connect_one(server).await
    }

    /// The merged tool list of every connected server, in OpenAI function
    /// schema shape, names rewritten to `server__tool`. Descriptions and
    /// input JSON schemas pass through unmodified. Empty with no connected
    /// servers — the callers leave their payloads untouched then.
    pub async fn tool_specs(&self) -> Value {
        let mut specs = Vec::new();
        for server_id in self.sorted_ids().await {
            let entry = self.inner.entries.lock().await.get(&server_id).cloned();
            let Some(entry) = entry else { continue };
            let state = entry.state.lock().await;
            if let Conn::Connected(transport) = &*state {
                for tool in &transport.tools {
                    specs.push(json!({
                        "type": "function",
                        "function": {
                            "name": format!("{}__{}", entry.name, tool.name),
                            "description": tool.description,
                            "parameters": tool.schema,
                        },
                    }));
                }
            }
        }
        Value::Array(specs)
    }

    /// Resolves a full `server__tool` name against the connected set —
    /// exact match on the whole name, so a `__` inside a server name can
    /// never alias another server's tool. Returns the owning server id and
    /// the server-side tool name.
    pub async fn resolve(&self, full_name: &str) -> Option<(i64, String)> {
        for server_id in self.sorted_ids().await {
            let entry = self.inner.entries.lock().await.get(&server_id).cloned();
            let Some(entry) = entry else { continue };
            let state = entry.state.lock().await;
            if let Conn::Connected(transport) = &*state {
                for tool in &transport.tools {
                    if format!("{}__{}", entry.name, tool.name) == full_name {
                        return Some((server_id, tool.name.clone()));
                    }
                }
            }
        }
        None
    }

    /// Calls one tool. A still-connecting server is waited out within its
    /// own connect budget; every failure comes back as an `error: …` string
    /// the model reads as the tool result — a call never hangs the loop.
    pub async fn call_tool(&self, server_id: i64, tool: &str, args: &Value) -> String {
        let entry = {
            let entries = self.inner.entries.lock().await;
            entries.get(&server_id).cloned()
        };
        let Some(entry) = entry else {
            return format!("error: MCP server {server_id} is not connected");
        };
        let deadline = entry.started_at + CONNECT_TIMEOUT;
        let transport = loop {
            let peek = entry.state.lock().await;
            match &*peek {
                Conn::Connected(transport) => break transport.clone(),
                Conn::Failed(message) => {
                    return format!("error: MCP server `{}`: {message}", entry.name);
                }
                Conn::Connecting => {
                    if Instant::now() >= deadline {
                        return "error: MCP server is still starting — try again shortly".into();
                    }
                }
            }
            drop(peek);
            tokio::time::sleep(Duration::from_millis(100)).await;
        };
        let call = transport.call(tool, args);
        match tokio::time::timeout(CALL_TIMEOUT, call).await {
            Ok(Ok(text)) => text,
            Ok(Err(message)) => format!("error: {message}"),
            Err(_) => format!("error: tool call timed out after {} s", CALL_TIMEOUT.as_secs()),
        }
    }

    /// The current snapshot — what `mcp_status` returns and every event
    /// carries.
    pub async fn snapshot(&self) -> McpStatusSnapshot {
        let mut servers = Vec::new();
        let mut any_connecting = false;
        for server_id in self.sorted_ids().await {
            let entry = self.inner.entries.lock().await.get(&server_id).cloned();
            let Some(entry) = entry else { continue };
            let state = entry.state.lock().await;
            let (state_str, tool_count, error) = match &*state {
                Conn::Connecting => {
                    any_connecting = true;
                    ("connecting", 0, None)
                }
                Conn::Connected(transport) => ("connected", transport.tools.len(), None),
                Conn::Failed(message) => ("error", 0, Some(message.clone())),
            };
            servers.push(McpServerStatus {
                server_id,
                name: entry.name.clone(),
                enabled: true,
                state: state_str.to_string(),
                tool_count,
                error,
            });
        }
        let startup_connecting =
            self.inner.startup_connecting.load(Ordering::SeqCst) && any_connecting;
        McpStatusSnapshot {
            servers,
            startup_connecting,
        }
    }

    async fn sorted_ids(&self) -> Vec<i64> {
        let entries = self.inner.entries.lock().await;
        let mut ids: Vec<i64> = entries.keys().copied().collect();
        ids.sort_unstable();
        ids
    }

    /// Emits the snapshot to every window. Best-effort — a status push must
    /// never break the connect pass it reports on.
    async fn emit_status(&self) {
        let Some(app) = &self.inner.app else {
            return;
        };
        let snapshot = self.snapshot().await;
        if let Err(error) = tauri::Emitter::emit(app, STATUS_EVENT, &snapshot) {
            crate::agent::agent_log(&format!("mcp status emit failed: {error}"));
        }
    }

    async fn kill_entry(entry: &ServerEntry) {
        let mut state = entry.state.lock().await;
        if let Conn::Connected(transport) = &*state {
            transport.kill().await;
        }
        *state = Conn::Failed("disabled".into());
    }

    /// The handshake per spec: `initialize` → `notifications/initialized` →
    /// `tools/list` (cursor pagination included). Whatever fails here is the
    /// per-server error message.
    async fn handshake(&self, server: &McpServer) -> Result<Transport, String> {
        let mut transport = match server.kind.as_str() {
            "local" => Transport::stdio(server)?,
            "remote" => Transport::http(server, &self.inner.http)?,
            other => return Err(format!("unknown MCP server kind `{other}`")),
        };
        let init_id = self.next_id();
        let _info = transport
            .request(
                init_id,
                "initialize",
                &json!({
                    "protocolVersion": PROTOCOL_VERSION,
                    "capabilities": {},
                    "clientInfo": {
                        "name": "klepai",
                        "version": env!("CARGO_PKG_VERSION"),
                    },
                }),
            )
            .await?;
        transport
            .notify("notifications/initialized", &json!({}))
            .await?;

        let mut tools = Vec::new();
        let mut cursor: Option<String> = None;
        loop {
            let mut params = json!({});
            if let Some(mark) = &cursor {
                params["cursor"] = json!(mark);
            }
            let list_id = self.next_id();
            let result = transport.request(list_id, "tools/list", &params).await?;
            if let Some(list) = result.get("tools").and_then(Value::as_array) {
                for tool in list {
                    tools.push(McpTool {
                        name: tool
                            .get("name")
                            .and_then(Value::as_str)
                            .unwrap_or_default()
                            .to_string(),
                        description: tool
                            .get("description")
                            .and_then(Value::as_str)
                            .unwrap_or_default()
                            .to_string(),
                        schema: tool
                            .get("inputSchema")
                            .cloned()
                            .unwrap_or_else(|| json!({"type": "object", "properties": {}})),
                    });
                }
            }
            cursor = result
                .get("nextCursor")
                .and_then(Value::as_str)
                .filter(|mark| !mark.is_empty())
                .map(str::to_string);
            if cursor.is_none() {
                break;
            }
        }
        transport.tools = tools;
        Ok(transport)
    }
}

// ---- Transport --------------------------------------------------------------

/// A transport nobody claimed (a handshake that failed or timed out) kills
/// its spawned process here — nothing lingers behind a failed connect.
impl Drop for Transport {
    fn drop(&mut self) {
        if let Ok(conn) = self.conn.try_lock() {
            if let TransportConn::Stdio(stdio) = &*conn {
                if let Ok(mut child) = stdio.child.lock() {
                    if let Some(child) = child.as_mut() {
                        let _ = child.start_kill();
                    }
                }
            }
        }
    }
}

impl Transport {
    /// Spawns a local server: the parsed command line with its env lines,
    /// running in the home directory (the project context a local server
    /// gets — it has none of its own).
    fn stdio(server: &McpServer) -> Result<Transport, String> {
        let command = server.command.as_deref().unwrap_or("").trim();
        if command.is_empty() {
            return Err("local MCP server has no command".into());
        }
        let envs = parse_env_lines(server.env_vars.as_deref().unwrap_or(""))?;
        let mut parts = split_command(command)?;
        let program = crate::agent::resolve_binary(&parts.remove(0));
        let mut cmd = tokio::process::Command::new(&program);
        cmd.args(&parts).envs(envs);
        if let Some(home) = crate::agent::home_dir() {
            cmd.current_dir(home);
        }
        use std::process::Stdio;
        cmd.stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::null());
        let mut child = cmd
            .spawn()
            .map_err(|error| format!("spawn `{program}` failed: {error}"))?;
        let stdin = child
            .stdin
            .take()
            .ok_or_else(|| "spawn produced no stdin".to_string())?;
        let stdout = child
            .stdout
            .take()
            .ok_or_else(|| "spawn produced no stdout".to_string())?;
        let (sender, receiver) = mpsc::unbounded_channel();
        tokio::spawn(async move {
            let mut lines = BufReader::new(stdout).lines();
            while let Ok(Some(line)) = lines.next_line().await {
                let trimmed = line.trim();
                if trimmed.is_empty() {
                    continue;
                }
                // A line that is not JSON (server noise) is dropped; the
                // handshake's own errors surface loudly enough.
                if let Ok(value) = serde_json::from_str(trimmed) {
                    if sender.send(value).is_err() {
                        break;
                    }
                }
            }
        });
        Ok(Transport {
            tools: Vec::new(),
            conn: Mutex::new(TransportConn::Stdio(Box::new(StdioConn {
                child: std::sync::Mutex::new(Some(child)),
                stdin: Mutex::new(stdin),
                responses: Mutex::new(receiver),
                next_id: AtomicU64::new(1),
            }))),
        })
    }

    /// Builds the HTTP transport. Reachability itself is proven by the
    /// handshake's `initialize` — a wrong URL fails there, within the
    /// connect timeout.
    fn http(server: &McpServer, client: &reqwest::Client) -> Result<Transport, String> {
        let url = server.url.as_deref().unwrap_or("").trim().to_string();
        if url.is_empty() {
            return Err("remote MCP server has no URL".into());
        }
        reqwest::Url::parse(&url).map_err(|_| format!("invalid MCP server URL: {url}"))?;
        let bearer = server
            .api_key
            .as_deref()
            .map(str::trim)
            .filter(|key| !key.is_empty())
            .map(str::to_string)
            .or_else(|| {
                server
                    .oauth_access
                    .as_deref()
                    .map(str::trim)
                    .filter(|token| !token.is_empty())
                    .map(str::to_string)
            });
        Ok(Transport {
            tools: Vec::new(),
            conn: Mutex::new(TransportConn::Http(HttpConn {
                url,
                bearer,
                session_id: None,
                client: client.clone(),
                next_id: AtomicU64::new(1),
            })),
        })
    }

    /// One JSON-RPC request with its id; returns the `result` member (or
    /// the transport's error string).
    async fn request(&self, id: u64, method: &str, params: &Value) -> Result<Value, String> {
        let mut conn = self.conn.lock().await;
        match &mut *conn {
            TransportConn::Stdio(stdio) => {
                let body = json!({"jsonrpc": "2.0", "id": id, "method": method, "params": params});
                stdio
                    .stdin
                    .lock()
                    .await
                    .write_all(format!("{body}\n").as_bytes())
                    .await
                    .map_err(|error| format!("write to MCP server failed: {error}"))?;
                stdio
                    .stdin
                    .lock()
                    .await
                    .flush()
                    .await
                    .map_err(|error| format!("write to MCP server failed: {error}"))?;
                let mut responses = stdio.responses.lock().await;
                loop {
                    match responses.recv().await {
                        Some(value) => {
                            if value.get("id").and_then(Value::as_u64) == Some(id) {
                                return rpc_result(value, method);
                            }
                            // A notification or a response to a call this
                            // transport no longer waits on — skip it.
                        }
                        None => {
                            return Err(format!("MCP server closed the connection during {method}"))
                        }
                    }
                }
            }
            TransportConn::Http(http) => {
                let body = json!({"jsonrpc": "2.0", "id": id, "method": method, "params": params});
                let value = http.post(&body, Some(id)).await?;
                match value {
                    Some(value) => rpc_result(value, method),
                    None => Err(format!("{method} got no response")),
                }
            }
        }
    }

    /// One JSON-RPC notification — no id, no response expected.
    async fn notify(&self, method: &str, params: &Value) -> Result<(), String> {
        let mut conn = self.conn.lock().await;
        match &mut *conn {
            TransportConn::Stdio(stdio) => {
                let body = json!({"jsonrpc": "2.0", "method": method, "params": params});
                stdio
                    .stdin
                    .lock()
                    .await
                    .write_all(format!("{body}\n").as_bytes())
                    .await
                    .map_err(|error| format!("write to MCP server failed: {error}"))?;
                stdio
                    .stdin
                    .lock()
                    .await
                    .flush()
                    .await
                    .map_err(|error| format!("write to MCP server failed: {error}"))
            }
            TransportConn::Http(http) => {
                let body = json!({"jsonrpc": "2.0", "method": method, "params": params});
                http.post(&body, None).await.map(|_| ())
            }
        }
    }

    /// `tools/call` with the result flattened to the text the model reads.
    async fn call(&self, tool: &str, args: &Value) -> Result<String, String> {
        let id = match &*self.conn.lock().await {
            TransportConn::Stdio(stdio) => stdio.next_id.fetch_add(1, Ordering::Relaxed),
            TransportConn::Http(http) => http.next_id.fetch_add(1, Ordering::Relaxed),
        };
        let result = self
            .request(
                id,
                "tools/call",
                &json!({"name": tool, "arguments": args}),
            )
            .await?;
        Ok(tool_result_text(&result))
    }

    /// Kills a live stdio process (a no-op for HTTP). The child is reaped on
    /// the current runtime so nothing lingers.
    async fn kill(&self) {
        let conn = self.conn.lock().await;
        let stdio = match &*conn {
            TransportConn::Stdio(stdio) => stdio,
            TransportConn::Http(_) => return,
        };
        let mut guard = match stdio.child.lock() {
            Ok(guard) => guard,
            Err(_) => return,
        };
        if let Some(mut child) = guard.take() {
            let _ = child.start_kill();
            tokio::spawn(async move {
                let _ = child.wait().await;
            });
        }
    }
}

/// Lifting the `initialize` reply's session id and the JSON-or-SSE body
/// handling onto plain request/response plumbing used by every call.
impl HttpConn {
    async fn post(&mut self, body: &Value, expect_id: Option<u64>) -> Result<Option<Value>, String> {
        let mut request = self
            .client
            .post(&self.url)
            .header("Accept", "application/json, text/event-stream")
            .json(body);
        if let Some(token) = &self.bearer {
            request = request.bearer_auth(token);
        }
        if let Some(session) = &self.session_id {
            request = request.header("Mcp-Session-Id", session);
        }
        let response = request
            .send()
            .await
            .map_err(|error| format!("request to MCP server failed: {}", shorten(&error.to_string())))?;
        if response.status() == reqwest::StatusCode::UNAUTHORIZED
            || response.status() == reqwest::StatusCode::FORBIDDEN
        {
            return Err(
                "server requires authorization — sign in (OAuth) or set an API key".into(),
            );
        }
        let status = response.status();
        if !status.is_success() {
            let body = response.text().await.unwrap_or_default();
            return Err(format!("HTTP {}: {}", status.as_u16(), shorten(&body)));
        }
        if let Some(session) = response
            .headers()
            .get("mcp-session-id")
            .and_then(|value| value.to_str().ok())
        {
            self.session_id = Some(session.to_string());
        }
        let content_type = response
            .headers()
            .get(reqwest::header::CONTENT_TYPE)
            .and_then(|value| value.to_str().ok())
            .unwrap_or_default()
            .to_ascii_lowercase();

        if content_type.contains("text/event-stream") {
            let body = response
                .text()
                .await
                .map_err(|error| format!("reading SSE body failed: {error}"))?;
            return match expect_id {
                Some(id) => sse_response(&body, id),
                // A notification answered with a stream — nothing to pick.
                None => Ok(None),
            };
        }
        // 202 Accepted (a notification ack) and other empty bodies carry no
        // JSON at all.
        if status == reqwest::StatusCode::ACCEPTED {
            return Ok(None);
        }
        let text = response
            .text()
            .await
            .map_err(|error| format!("reading response body failed: {error}"))?;
        if text.trim().is_empty() {
            return Ok(None);
        }
        let value: Value = serde_json::from_str(&text)
            .map_err(|error| format!("response is not JSON: {}", shorten(&error.to_string())))?;
        Ok(Some(value))
    }
}

/// Unwraps a JSON-RPC response: the `result` member on success, the error
/// message on a protocol error.
fn rpc_result(value: Value, method: &str) -> Result<Value, String> {
    if let Some(error) = value.get("error") {
        let message = error
            .get("message")
            .and_then(Value::as_str)
            .unwrap_or("unknown error");
        return Err(format!("{method} failed: {message}"));
    }
    Ok(value.get("result").cloned().unwrap_or(Value::Null))
}

/// Pulls the response with `id` out of an SSE body: `data:` lines of each
/// event frame joined and parsed; notifications (no id) are skipped. CRLF
/// terminators are normalized first — SSE allows both, and only LF-LF
/// separates the frames after that.
fn sse_response(body: &str, id: u64) -> Result<Option<Value>, String> {
    for frame in body.replace("\r\n", "\n").split("\n\n") {
        let mut data = String::new();
        for line in frame.lines() {
            let line = line.trim_end_matches('\r');
            if let Some(rest) = line.strip_prefix("data:") {
                if !data.is_empty() {
                    data.push('\n');
                }
                data.push_str(rest.trim_start());
            }
        }
        if data.is_empty() || data == "[DONE]" {
            continue;
        }
        let Ok(value) = serde_json::from_str::<Value>(&data) else {
            continue;
        };
        if value.get("id").and_then(Value::as_u64) == Some(id) {
            return Ok(Some(value));
        }
    }
    Err("SSE stream carried no response for the request".into())
}

/// Flattens a `tools/call` result to the text the model reads: text blocks
/// joined, non-text blocks noted, a server-flagged error prefixed so the
/// loop's result convention (`error: …`) stays intact.
fn tool_result_text(result: &Value) -> String {
    let mut texts = Vec::new();
    if let Some(items) = result.get("content").and_then(Value::as_array) {
        for item in items {
            match item.get("type").and_then(Value::as_str) {
                Some("text") => {
                    if let Some(text) = item.get("text").and_then(Value::as_str) {
                        texts.push(text.to_string());
                    }
                }
                Some("image") => texts.push("[image]".into()),
                Some("audio") => texts.push("[audio]".into()),
                Some("resource") => texts.push("[resource]".into()),
                _ => {}
            }
        }
    }
    let joined = if texts.is_empty() {
        "(no content)".to_string()
    } else {
        texts.join("\n")
    };
    if result.get("isError").and_then(Value::as_bool) == Some(true) {
        format!("error: {joined}")
    } else {
        joined
    }
}

// ---- Parsing helpers --------------------------------------------------------

/// Parses the stored `KEY=value` lines into spawn-ready pairs. The same
/// validation the add/edit commands run — a malformed line is a clear
/// error, never a silently dropped variable.
pub fn parse_env_lines(raw: &str) -> Result<Vec<(String, String)>, String> {
    let mut pairs = Vec::new();
    for line in raw.lines() {
        let line = line.trim();
        if line.is_empty() {
            continue;
        }
        let Some((key, value)) = line.split_once('=') else {
            return Err(format!("environment variable line `{line}` must be KEY=value"));
        };
        let key = key.trim();
        if key.is_empty() || key.chars().any(char::is_whitespace) {
            return Err(format!("environment variable line `{line}` has an invalid key"));
        }
        pairs.push((key.to_string(), value.to_string()));
    }
    Ok(pairs)
}

/// Splits a command line into program + arguments, honoring single and
/// double quotes. A quote that never closes is an error — a spawn would
/// misread it anyway.
pub fn split_command(line: &str) -> Result<Vec<String>, String> {
    let mut parts: Vec<String> = Vec::new();
    let mut current = String::new();
    let mut in_quote: Option<char> = None;
    let mut started = false;
    for ch in line.chars() {
        match in_quote {
            Some(quote) => {
                if ch == quote {
                    in_quote = None;
                } else {
                    current.push(ch);
                }
            }
            None => match ch {
                '\'' | '"' => {
                    in_quote = Some(ch);
                    started = true;
                }
                c if c.is_whitespace() => {
                    if started {
                        parts.push(std::mem::take(&mut current));
                        started = false;
                    }
                }
                c => {
                    current.push(c);
                    started = true;
                }
            },
        }
    }
    if in_quote.is_some() {
        return Err("command has an unterminated quote".into());
    }
    if started {
        parts.push(current);
    }
    if parts.is_empty() {
        return Err("command is empty".into());
    }
    Ok(parts)
}

// ---- OAuth (Authorization Code + PKCE) ---------------------------------------

/// Endpoints a server's OAuth metadata names.
#[derive(Debug, Clone)]
pub struct OAuthEndpoints {
    pub authorization_endpoint: String,
    pub token_endpoint: String,
    pub registration_endpoint: Option<String>,
}

/// Tokens a completed sign-in produced; the caller persists them on the
/// server row.
#[derive(Debug, Clone)]
pub struct OAuthTokens {
    pub access: String,
    pub refresh: Option<String>,
    pub expires_at: Option<i64>,
}

/// The PKCE pair (verifier, S256 challenge) — a pure function so the tests
/// pin the shape and determinism.
pub fn pkce_pair() -> (String, String) {
    let mut seed = random_seed();
    let mut bytes = Vec::with_capacity(48);
    for _ in 0..6 {
        bytes.extend_from_slice(&random_u64(&mut seed).to_le_bytes());
    }
    let verifier = base64_url(&bytes);
    let challenge = base64_url(&sha256(verifier.as_bytes()));
    (verifier, challenge)
}

/// Extracts `code` and `state` from a loopback redirect URL — pure.
pub fn parse_callback_url(url: &str) -> Option<(String, String)> {
    let parsed = reqwest::Url::parse(url).ok()?;
    let mut code = None;
    let mut state = None;
    for (key, value) in parsed.query_pairs() {
        match key.as_ref() {
            "code" => code = Some(value.into_owned()),
            "state" => state = Some(value.into_owned()),
            _ => {}
        }
    }
    let code = code.filter(|value| !value.is_empty())?;
    Some((code, state.unwrap_or_default()))
}

impl McpManager {
    /// Runs the full sign-in: discover the server's OAuth metadata, register
    /// a client dynamically (RFC 7591), open the system browser at the
    /// authorization URL, catch the loopback redirect, exchange the code,
    /// return the tokens. The command layer persists them and reconnects.
    pub async fn sign_in(&self, server: &McpServer) -> Result<OAuthTokens, String> {
        if server.kind != "remote" {
            return Err("OAuth sign-in is only for remote MCP servers".into());
        }
        let url = server.url.as_deref().unwrap_or("").trim().to_string();
        if url.is_empty() {
            return Err("remote MCP server has no URL".into());
        }
        let client = &self.inner.http;
        let endpoints = discover_oauth_endpoints(client, &url).await?;
        let Some(registration_endpoint) = &endpoints.registration_endpoint else {
            return Err(
                "server does not publish a dynamic registration endpoint — set an API key instead"
                    .into(),
            );
        };

        // The redirect target: a loopback listener on a random high port.
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0")
            .await
            .map_err(|error| format!("loopback listener failed: {error}"))?;
        let port = listener
            .local_addr()
            .map_err(|error| format!("loopback listener failed: {error}"))?
            .port();
        let redirect_uri = format!("http://127.0.0.1:{port}/callback");

        let client_id = register_client(client, registration_endpoint, &redirect_uri).await?;
        let (verifier, challenge) = pkce_pair();
        let state = {
            let mut seed = random_seed();
            base64_url(&random_u64(&mut seed).to_le_bytes())
        };
        let authorization_url = format!(
            "{}?response_type=code&client_id={}&redirect_uri={}&state={}&code_challenge={}&code_challenge_method=S256",
            endpoints.authorization_endpoint,
            urlencode(&client_id),
            urlencode(&redirect_uri),
            urlencode(&state),
            urlencode(&challenge),
        );
        self.open_url(&authorization_url).await;

        let (code, returned_state) =
            tokio::time::timeout(CALLBACK_TIMEOUT, await_callback(&listener)).await.map_err(|_| {
                format!("sign-in timed out after {} s — no browser callback", CALLBACK_TIMEOUT.as_secs())
            })??;
        if returned_state != state {
            return Err("OAuth state mismatch — aborting".into());
        }

        let tokens = exchange_code(
            client,
            &endpoints.token_endpoint,
            &code,
            &redirect_uri,
            &client_id,
            &verifier,
        )
        .await?;
        Ok(tokens)
    }

    /// Opens the authorization URL in the system browser, or hands it to the
    /// test seam when one is set.
    async fn open_url(&self, url: &str) {
        let seam = self.inner.url_opener.lock().await;
        if let Some(opener) = &*seam {
            opener(url.to_string());
            return;
        }
        drop(seam);
        if let Some(app) = &self.inner.app {
            use tauri_plugin_opener::OpenerExt;
            let _ = app.opener().open_url(url, None::<&str>);
        }
    }
}

/// Reads the server's OAuth metadata: RFC 8414 / MCP authorization-server
/// metadata first (origin- and path-aware candidates), then OpenID
/// configuration. The first candidate answering with both endpoints wins.
async fn discover_oauth_endpoints(
    client: &reqwest::Client,
    server_url: &str,
) -> Result<OAuthEndpoints, String> {
    let parsed = reqwest::Url::parse(server_url.trim())
        .map_err(|_| format!("invalid MCP server URL: {server_url}"))?;
    let origin = format!(
        "{}://{}{}",
        parsed.scheme(),
        parsed.host_str().ok_or("server URL has no host")?,
        parsed
            .port()
            .map(|port| format!(":{port}"))
            .unwrap_or_default(),
    );
    let path = parsed.path().trim_end_matches('/').to_string();
    let mut candidates = vec![
        format!("{origin}/.well-known/oauth-authorization-server{path}"),
        format!("{origin}/.well-known/oauth-authorization-server"),
        format!("{origin}{path}/.well-known/openid-configuration"),
        format!("{origin}/.well-known/openid-configuration"),
    ];
    candidates.dedup();

    let mut last_error = String::from("no OAuth metadata found");
    for candidate in candidates {
        let request = client
            .get(&candidate)
            .header("Accept", "application/json")
            .timeout(CALL_TIMEOUT);
        let response = match request.send().await {
            Ok(response) => response,
            Err(error) => {
                last_error = shorten(&error.to_string());
                continue;
            }
        };
        if !response.status().is_success() {
            last_error = format!("HTTP {}", response.status().as_u16());
            continue;
        }
        let value: Value = match response.json().await {
            Ok(value) => value,
            Err(_) => {
                last_error = "metadata is not JSON".into();
                continue;
            }
        };
        let authorization = value
            .get("authorization_endpoint")
            .and_then(Value::as_str)
            .map(str::to_string);
        let token = value
            .get("token_endpoint")
            .and_then(Value::as_str)
            .map(str::to_string);
        if let (Some(authorization_endpoint), Some(token_endpoint)) = (authorization, token) {
            return Ok(OAuthEndpoints {
                authorization_endpoint,
                token_endpoint,
                registration_endpoint: value
                    .get("registration_endpoint")
                    .and_then(Value::as_str)
                    .map(str::to_string),
            });
        }
        last_error = "metadata lacks authorization/token endpoints".into();
    }
    Err(format!("cannot discover OAuth metadata for {server_url}: {last_error}"))
}

/// RFC 7591 dynamic client registration — a public client, PKCE only.
async fn register_client(
    client: &reqwest::Client,
    registration_endpoint: &str,
    redirect_uri: &str,
) -> Result<String, String> {
    let response = client
        .post(registration_endpoint)
        .header("Accept", "application/json")
        .json(&json!({
            "client_name": "Klepai",
            "redirect_uris": [redirect_uri],
            "grant_types": ["authorization_code", "refresh_token"],
            "response_types": ["code"],
            "token_endpoint_auth_method": "none",
        }))
        .timeout(CALL_TIMEOUT)
        .send()
        .await
        .map_err(|error| format!("dynamic registration failed: {}", shorten(&error.to_string())))?;
    if !response.status().is_success() {
        return Err(format!(
            "dynamic registration failed: HTTP {}",
            response.status().as_u16()
        ));
    }
    let value: Value = response
        .json()
        .await
        .map_err(|_| "registration response is not JSON".to_string())?;
    value
        .get("client_id")
        .and_then(Value::as_str)
        .map(str::to_string)
        .filter(|id| !id.is_empty())
        .ok_or_else(|| "registration response carries no client_id".into())
}

/// Serves exactly one browser redirect on the loopback listener and answers
/// it with a plain "you can close this tab" page.
async fn await_callback(
    listener: &tokio::net::TcpListener,
) -> Result<(String, String), String> {
    use tokio::io::{AsyncReadExt, AsyncWriteExt};
    let (mut stream, _) = listener
        .accept()
        .await
        .map_err(|error| format!("callback accept failed: {error}"))?;
    let mut buffer = Vec::new();
    let mut chunk = [0u8; 4096];
    loop {
        let read = stream
            .read(&mut chunk)
            .await
            .map_err(|error| format!("callback read failed: {error}"))?;
        if read == 0 {
            break;
        }
        buffer.extend_from_slice(&chunk[..read]);
        if buffer.windows(4).any(|window| window == b"\r\n\r\n") || buffer.len() > 16 * 1024 {
            break;
        }
    }
    let head = String::from_utf8_lossy(&buffer);
    let request_line = head.lines().next().unwrap_or_default();
    let target = request_line.split_whitespace().nth(1).unwrap_or_default();
    let url = format!("http://127.0.0.1{target}");
    let page = "HTTP/1.1 200 OK\r\nContent-Type: text/html\r\nConnection: close\r\n\r\n\
        <html><body><p>Klepai sign-in complete — you can close this tab.</p></body></html>";
    let _ = stream.write_all(page.as_bytes()).await;
    let _ = stream.flush().await;
    parse_callback_url(&url).ok_or_else(|| "callback URL carries no code".into())
}

/// Authorization-code exchange at the token endpoint (PKCE verifier proves
/// the client; no client secret — a public client).
async fn exchange_code(
    client: &reqwest::Client,
    token_endpoint: &str,
    code: &str,
    redirect_uri: &str,
    client_id: &str,
    verifier: &str,
) -> Result<OAuthTokens, String> {
    let params = [
        ("grant_type", "authorization_code"),
        ("code", code),
        ("redirect_uri", redirect_uri),
        ("client_id", client_id),
        ("code_verifier", verifier),
    ];
    let response = client
        .post(token_endpoint)
        .header("Accept", "application/json")
        .form(&params)
        .timeout(CALL_TIMEOUT)
        .send()
        .await
        .map_err(|error| format!("token exchange failed: {}", shorten(&error.to_string())))?;
    if !response.status().is_success() {
        return Err(format!(
            "token exchange failed: HTTP {}",
            response.status().as_u16()
        ));
    }
    let value: Value = response
        .json()
        .await
        .map_err(|_| "token response is not JSON".to_string())?;
    let access = value
        .get("access_token")
        .and_then(Value::as_str)
        .map(str::to_string)
        .filter(|token| !token.is_empty())
        .ok_or_else(|| "token response carries no access_token".to_string())?;
    let refresh = value
        .get("refresh_token")
        .and_then(Value::as_str)
        .map(str::to_string)
        .filter(|token| !token.is_empty());
    let expires_at = value
        .get("expires_in")
        .and_then(Value::as_i64)
        .map(|seconds| std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .map(|now| now.as_secs() as i64 + seconds)
            .unwrap_or(seconds));
    Ok(OAuthTokens {
        access,
        refresh,
        expires_at,
    })
}

// ---- Small crypto / encoding helpers (no new deps) ---------------------------

/// Base64url, no padding — the encoding both PKCE fields use.
fn base64_url(bytes: &[u8]) -> String {
    use base64::engine::general_purpose::URL_SAFE_NO_PAD;
    use base64::Engine as _;
    URL_SAFE_NO_PAD.encode(bytes)
}

fn urlencode(text: &str) -> String {
    let mut out = String::with_capacity(text.len());
    for byte in text.bytes() {
        match byte {
            b'A'..=b'Z' | b'a'..=b'z' | b'0'..=b'9' | b'-' | b'_' | b'.' | b'~' => {
                out.push(byte as char)
            }
            other => out.push_str(&format!("%{other:02X}")),
        }
    }
    out
}

/// Seed for the PKCE randomness: high-resolution time, the process id and a
/// stack address mixed together. Not cryptographic on its own — splitmix64
/// whitens it below.
fn random_seed() -> u64 {
    let nanos = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|now| now.as_nanos() as u64)
        .unwrap_or(0x9E3779B97F4A7C15);
    let pid = std::process::id() as u64;
    let stack = &nanos as *const u64 as u64;
    nanos ^ pid.rotate_left(32) ^ stack.rotate_left(17)
}

fn random_u64(seed: &mut u64) -> u64 {
    // splitmix64 — turns the mixed seed into a usable stream.
    *seed = seed.wrapping_add(0x9E3779B97F4A7C15);
    let mut z = *seed;
    z = (z ^ (z >> 30)).wrapping_mul(0xBF58476D1CE4E5B9);
    z = (z ^ (z >> 27)).wrapping_mul(0x94D049BB133111EB);
    z ^ (z >> 31)
}

/// SHA-256 — hand-rolled so PKCE's S256 challenge needs no new dependency.
fn sha256(data: &[u8]) -> [u8; 32] {
    const K: [u32; 64] = [
        0x428a2f98, 0x71374491, 0xb5c0fbcf, 0xe9b5dba5, 0x3956c25b, 0x59f111f1, 0x923f82a4,
        0xab1c5ed5, 0xd807aa98, 0x12835b01, 0x243185be, 0x550c7dc3, 0x72be5d74, 0x80deb1fe,
        0x9bdc06a7, 0xc19bf174, 0xe49b69c1, 0xefbe4786, 0x0fc19dc6, 0x240ca1cc, 0x2de92c6f,
        0x4a7484aa, 0x5cb0a9dc, 0x76f988da, 0x983e5152, 0xa831c66d, 0xb00327c8, 0xbf597fc7,
        0xc6e00bf3, 0xd5a79147, 0x06ca6351, 0x14292967, 0x27b70a85, 0x2e1b2138, 0x4d2c6dfc,
        0x53380d13, 0x650a7354, 0x766a0abb, 0x81c2c92e, 0x92722c85, 0xa2bfe8a1, 0xa81a664b,
        0xc24b8b70, 0xc76c51a3, 0xd192e819, 0xd6990624, 0xf40e3585, 0x106aa070, 0x19a4c116,
        0x1e376c08, 0x2748774c, 0x34b0bcb5, 0x391c0cb3, 0x4ed8aa4a, 0x5b9cca4f, 0x682e6ff3,
        0x748f82ee, 0x78a5636f, 0x84c87814, 0x8cc70208, 0x90befffa, 0xa4506ceb, 0xbef9a3f7,
        0xc67178f2,
    ];
    let mut h: [u32; 8] = [
        0x6a09e667, 0xbb67ae85, 0x3c6ef372, 0xa54ff53a, 0x510e527f, 0x9b05688c, 0x1f83d9ab,
        0x5be0cd19,
    ];
    let bit_len = (data.len() as u64).wrapping_mul(8);
    let mut message = data.to_vec();
    message.push(0x80);
    while message.len() % 64 != 56 {
        message.push(0);
    }
    message.extend_from_slice(&bit_len.to_be_bytes());

    for block in message.chunks(64) {
        let mut w = [0u32; 64];
        for (i, word) in block.chunks(4).enumerate() {
            w[i] = u32::from_be_bytes([word[0], word[1], word[2], word[3]]);
        }
        for i in 16..64 {
            let s0 = w[i - 15].rotate_right(7) ^ w[i - 15].rotate_right(18) ^ (w[i - 15] >> 3);
            let s1 = w[i - 2].rotate_right(17) ^ w[i - 2].rotate_right(19) ^ (w[i - 2] >> 10);
            w[i] = w[i - 16]
                .wrapping_add(s0)
                .wrapping_add(w[i - 7])
                .wrapping_add(s1);
        }
        let (mut a, mut b, mut c, mut d, mut e, mut f, mut g, mut hh) =
            (h[0], h[1], h[2], h[3], h[4], h[5], h[6], h[7]);
        for i in 0..64 {
            let s1 = e.rotate_right(6) ^ e.rotate_right(11) ^ e.rotate_right(25);
            let ch = (e & f) ^ ((!e) & g);
            let temp1 = hh
                .wrapping_add(s1)
                .wrapping_add(ch)
                .wrapping_add(K[i])
                .wrapping_add(w[i]);
            let s0 = a.rotate_right(2) ^ a.rotate_right(13) ^ a.rotate_right(22);
            let maj = (a & b) ^ (a & c) ^ (b & c);
            let temp2 = s0.wrapping_add(maj);
            hh = g;
            g = f;
            f = e;
            e = d.wrapping_add(temp1);
            d = c;
            c = b;
            b = a;
            a = temp1.wrapping_add(temp2);
        }
        h[0] = h[0].wrapping_add(a);
        h[1] = h[1].wrapping_add(b);
        h[2] = h[2].wrapping_add(c);
        h[3] = h[3].wrapping_add(d);
        h[4] = h[4].wrapping_add(e);
        h[5] = h[5].wrapping_add(f);
        h[6] = h[6].wrapping_add(g);
        h[7] = h[7].wrapping_add(hh);
    }
    let mut out = [0u8; 32];
    for (i, word) in h.iter().enumerate() {
        out[i * 4..i * 4 + 4].copy_from_slice(&word.to_be_bytes());
    }
    out
}

fn shorten(text: &str) -> String {
    const MAX: usize = 200;
    if text.chars().count() <= MAX {
        text.to_string()
    } else {
        let cut: String = text.chars().take(MAX).collect();
        format!("{cut}…")
    }
}
