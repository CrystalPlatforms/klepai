//! Tauri command layer — thin adapters between the UI and the Store/Gateway.
//!
//! No business logic here: each command maps one UI intent to one Store call
//! (or one Gateway call). The send pipeline is the exception — it orchestrates
//! persistence, auto-titling and streaming, which is why it lives here rather
//! than in either module.

use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::sync::atomic::Ordering;
use std::time::Duration;

use serde::Serialize;
use serde_json::{json, Value};
use tauri::ipc::Channel;
use tauri::State;
use tokio::sync::oneshot;

use crate::agent::{
    adapter_for, control_response_line, home_dir, permission_target, AgentEvent, AgentRunner,
    Segment, StdinHandle,
};
use crate::collision::{
    self, CollisionBlocker, CollisionCheck, RunRegistry, WorktreeOverrides,
};
use crate::gateway::{AbortFlag, ChatEvent, ChatOptions, ChatTurn, Endpoint, ModelInfo};
use crate::mcp::McpStatusSnapshot;
use crate::skills::{self, SkillStore};
use crate::store::{
    AgentKind, AllowedKind, AllowedRule, Conversation, McpServer, Message, Server, Settings, Skill,
    Store,
};
use crate::AppState;

type CmdResult<T> = Result<T, String>;

// ---- Conversation lifecycle event (v0.1.1) -----------------------------------

/// The global Tauri event a conversation's notification-worthy transitions
/// ride on: `finished`, `error`, `needs_input`, `needs_input_cleared`. The
/// frontend listens globally — the backend never needs to know which
/// conversation is open or whether the window is focused.
pub const LIFECYCLE_EVENT: &str = "conversation-lifecycle";

/// Payload of `LIFECYCLE_EVENT`. `message` carries the error text on kind
/// `error` and is absent otherwise.
#[derive(Serialize)]
pub struct ConversationLifecycle {
    pub conversation_id: i64,
    pub conversation_name: String,
    pub kind: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub message: Option<String>,
}

/// The conversation's display name at emission time — the send pipeline only
/// holds ids, so the title is read from the store here. A store failure falls
/// back to a stable placeholder instead of dropping the event.
fn conversation_name(state: &AppState, conversation_id: i64) -> String {
    state
        .store
        .lock()
        .ok()
        .and_then(|guard| guard.get_conversation(conversation_id).ok())
        .map(|conversation| conversation.title)
        .unwrap_or_else(|| format!("Conversation #{conversation_id}"))
}

/// Emits one `conversation-lifecycle` event to every window. Best-effort: a
/// notify surface must never break the run it reports on.
fn emit_lifecycle(
    state: &AppState,
    conversation_id: i64,
    kind: &str,
    message: Option<String>,
) {
    let Some(app) = state.app.get() else { return };
    let event = ConversationLifecycle {
        conversation_id,
        conversation_name: conversation_name(state, conversation_id),
        kind: kind.to_string(),
        message,
    };
    if let Err(error) = tauri::Emitter::emit(app, LIFECYCLE_EVENT, &event) {
        crate::agent::agent_log(&format!(
            "lifecycle emit failed conversation={conversation_id} kind={kind}: {error}"
        ));
    }
}

fn with_store<T>(
    state: &State<'_, AppState>,
    f: impl FnOnce(&Store) -> crate::store::Result<T>,
) -> CmdResult<T> {
    let guard = state.store.lock().map_err(|_| "store lock poisoned")?;
    f(&guard).map_err(|e| e.to_string())
}

// ---- Permissions (issue #28) ------------------------------------------------

/// Teaches the assistant Klepai's UI directives (issue #22): fenced blocks
/// with these info strings render as rich elements instead of code. Rides on
/// every request — natural chat, agent CLI prompts and the tool loop.
pub const UI_DIRECTIVES_HINT: &str = "Klepai renders these fenced blocks as rich UI elements when you emit them in a reply:\n\
- ```klepai-table with CSV (a header row, then data rows) — rendered as an interactive data table.\n\
- ```klepai-todos with JSON {\"items\":[{\"label\":\"…\",\"status\":\"pending|active|done\"}]} — rendered as a live goal-progress panel while you work; re-emit it as your plan or progress changes.\n\
- ```klepai-ts with a short label — rendered as a timestamp divider between sections.\n\
Use them sparingly, only when they genuinely help. Long multi-step tasks benefit most from klepai-todos: keep it current so the user can follow what you are doing right now.";

/// Appends the UI-directives hint to an assembled prompt.
fn with_ui_hint(mut prompt: String) -> String {
    if !prompt.is_empty() {
        prompt.push_str("\n\n---\n\n");
    }
    prompt.push_str(UI_DIRECTIVES_HINT);
    prompt
}

/// Teaches the Claude Code brain to trust its core tools (issue #32 HITL):
/// since CLI 2.1.306 defers most tools behind ToolSearch when many MCP
/// servers are configured, weaker models read the preamble, find no
/// Write/Bash in the index and conclude the tools are missing — the ask
/// never even reaches Klepai's permission gate. Only Claude Code has
/// ToolSearch, so the hint rides on its prompts alone.
pub const TOOLS_HINT: &str = "Your standard tools (Read, Write, Edit, Bash, Glob, Grep and the rest) are available right now — call them directly for file and shell work. ToolSearch only loads optional deferred extensions (MCP tools and similar); core tools are never in its index, so do not search for them there and never conclude a core tool is missing without trying it once.";

/// Appends the tools hint to a Claude Code prompt; other brains untouched.
pub fn with_tools_hint(kind: crate::store::AgentKind, mut prompt: String) -> String {
    if kind != crate::store::AgentKind::ClaudeCode {
        return prompt;
    }
    if !prompt.is_empty() {
        prompt.push_str("\n\n---\n\n");
    }
    prompt.push_str(TOOLS_HINT);
    prompt
}

/// What the permission gate is willing to approve without asking (issue
/// #32). `Command` matches a command family — the program sequence, so `npm`
/// covers `npm install` but not `git status`; `File` matches a file action —
/// `create` or `edit`, every path; `Tool` a whole tool by name. Public so the
/// integration tests drive the same mapping the gate uses.
pub fn rule_matches(rule: &AllowedRule, tool_name: &str, target: &str) -> bool {
    match AllowedKind::parse(&rule.kind) {
        Ok(AllowedKind::Command) => {
            (tool_name == "Bash" || tool_name == "run_command")
                && command_pattern(target) == command_pattern(&rule.pattern)
        }
        Ok(AllowedKind::File) => {
            matches!(
                tool_name,
                "Write" | "Edit" | "MultiEdit" | "NotebookEdit" | "write_file"
            ) && file_action(tool_name) == rule.pattern
        }
        Ok(AllowedKind::Tool) => tool_name == rule.pattern,
        Err(_) => false,
    }
}

/// The command family a shell ask belongs to (issue #32): the program of
/// every operator-separated segment (`&`, `;`, `|`), joined with `&&`.
/// `cd frontend && npm run build` is the family `cd && npm`; quotes are not
/// parsed — an operator inside a quoted string splits anyway, which at worst
/// asks again. Old full-command patterns derive their own family, so the
/// pre-#32 exact rule `npm test` reads as `npm` — the widening #32 asks for.
pub fn command_pattern(command: &str) -> String {
    command
        .split(['&', ';', '|'])
        .filter_map(|segment| segment.split_whitespace().next())
        .collect::<Vec<_>>()
        .join(" && ")
}

/// True when one of `rules` already covers this ask — the gate answers
/// without surfacing anything to the user.
pub fn auto_allowed(rules: &[AllowedRule], tool_name: &str, target: &str) -> bool {
    rules
        .iter()
        .any(|rule| rule_matches(rule, tool_name, target))
}

/// Which `AllowedKind` a permission ask collapses into when remembered.
fn rule_kind_for(tool_name: &str) -> AllowedKind {
    match tool_name {
        "Bash" | "run_command" => AllowedKind::Command,
        "Write" | "Edit" | "MultiEdit" | "NotebookEdit" | "write_file" => AllowedKind::File,
        _ => AllowedKind::Tool,
    }
}

/// The file action an ask performs (issue #32): the write tools create, the
/// edit tools edit. There is no delete tool — deletion rides Bash, so it is
/// covered by command families (`rm …` → the `rm` family).
fn file_action(tool_name: &str) -> &'static str {
    match tool_name {
        "Edit" | "MultiEdit" | "NotebookEdit" => "edit",
        _ => "create",
    }
}

/// The general pattern a remembered rule stores (issue #32): the command's
/// program sequence, the file action, or the tool name itself. Public so the
/// integration tests drive the same mapping `respond_permission` saves with.
pub fn rule_pattern_for(tool_name: &str, target: &str) -> String {
    match rule_kind_for(tool_name) {
        AllowedKind::File => file_action(tool_name).to_string(),
        AllowedKind::Command => command_pattern(target),
        AllowedKind::Tool => tool_name.to_string(),
    }
}

/// One ask waiting for the user's decision, keyed by request id in
/// `AppState.permissions`.
pub enum PendingPermission {
    /// A CLI agent awaits a `control_response` on its stdin.
    Cli {
        stdin: StdinHandle,
        input_json: String,
        tool_name: String,
        conversation_id: i64,
    },
    /// The server-brain tool loop awaits the decision through this channel.
    Loop {
        responder: oneshot::Sender<bool>,
        tool_name: String,
        target: String,
        conversation_id: i64,
    },
}

/// The conversation a pending ask belongs to — the lifecycle event's subject.
fn pending_conversation_id(pending: &PendingPermission) -> i64 {
    match pending {
        PendingPermission::Cli { conversation_id, .. }
        | PendingPermission::Loop { conversation_id, .. } => *conversation_id,
    }
}

/// Settings → Allowed: the global ("permanently") rules only.
#[tauri::command]
pub fn list_allowed_commands(state: State<'_, AppState>) -> CmdResult<Vec<AllowedRule>> {
    with_store(&state, |store| store.list_global_allowed_rules())
}

/// Removes one global rule from Settings → Allowed.
#[tauri::command]
pub fn delete_allowed_command(state: State<'_, AppState>, id: i64) -> CmdResult<()> {
    with_store(&state, |store| store.delete_allowed_rule(id))
}

/// The user's answer to a permission ask (issue #28): allow or deny, plus
/// whether to remember it — `None` just this once, `"conversation"` for this
/// conversation forever, `"global"` for every conversation (the Settings →
/// Allowed list).
#[tauri::command]
pub async fn respond_permission(
    state: State<'_, AppState>,
    request_id: String,
    allow: bool,
    remember: Option<String>,
    conversation_id: Option<i64>,
) -> CmdResult<()> {
    let pending = state
        .permissions
        .lock()
        .map_err(|_| "permission lock poisoned")?
        .remove(&request_id);
    let Some(pending) = pending else {
        return Err("no such permission request (already answered?)".into());
    };
    // The ask is gone from the map — tell every listener the conversation no
    // longer needs input (the sidebar status clears off this event).
    let lifecycle_conversation_id = pending_conversation_id(&pending);

    let (tool_name, target, rule_conversation_id) = match pending {
        PendingPermission::Cli {
            stdin,
            input_json,
            tool_name,
            conversation_id,
        } => {
            crate::agent::agent_log(&format!(
                "permission-answer request_id={request_id} allow={allow} tool={tool_name}"
            ));
            stdin.write_line(&control_response_line(&request_id, allow, &input_json));
            let target = permission_target(&tool_name, &input_json);
            (tool_name, target, conversation_id)
        }
        PendingPermission::Loop {
            responder,
            tool_name,
            target,
            conversation_id,
        } => {
            let _ = responder.send(allow);
            (tool_name, target, conversation_id)
        }
    };

    let remember = remember.as_deref();
    if matches!(remember, Some("conversation") | Some("global")) && allow {
        let scope: Option<i64> = if remember == Some("global") {
            None
        } else {
            Some(rule_conversation_id).or(conversation_id)
        };
        let kind = rule_kind_for(&tool_name);
        let pattern = rule_pattern_for(&tool_name, &target);
        with_store(&state, |store| {
            store.add_allowed_rule(scope, kind, &pattern)
        })?;
    }
    emit_lifecycle(&state, lifecycle_conversation_id, "needs_input_cleared", None);
    Ok(())
}

// ---- Servers ---------------------------------------------------------------

fn endpoint_of(server: &Server) -> Endpoint {
    Endpoint {
        kind: crate::store::ServerKind::parse(&server.kind).unwrap_or(crate::store::ServerKind::Ollama),
        base_url: server.base_url.clone(),
        api_key: server.api_key.clone(),
    }
}

#[tauri::command]
pub fn add_server(
    state: State<'_, AppState>,
    name: String,
    kind: String,
    base_url: String,
    api_key: Option<String>,
) -> CmdResult<Server> {
    with_store(&state, |store| {
        store.create_server(&name, &kind, &base_url, api_key.as_deref())
    })
}

#[tauri::command]
pub fn list_servers(state: State<'_, AppState>) -> CmdResult<Vec<Server>> {
    with_store(&state, |store| store.list_servers())
}

#[tauri::command]
pub fn update_server(
    state: State<'_, AppState>,
    id: i64,
    name: String,
    kind: String,
    base_url: String,
    api_key: Option<String>,
) -> CmdResult<()> {
    with_store(&state, |store| {
        store.update_server(id, &name, &kind, &base_url, api_key.as_deref())
    })
}

/// Deleting a server never touches past conversations (schema: ON DELETE SET
/// NULL), so this is a plain delete — nothing to clean up here.
#[tauri::command]
pub fn delete_server(state: State<'_, AppState>, id: i64) -> CmdResult<()> {
    with_store(&state, |store| store.delete_server(id))
}

/// Reachability check + model list in one probe; used by the Settings
/// "Test connection" button and the model picker alike.
#[tauri::command]
pub async fn list_server_models(state: State<'_, AppState>, id: i64) -> CmdResult<Vec<ModelInfo>> {
    let endpoint = {
        let guard = state.store.lock().map_err(|_| "store lock poisoned")?;
        let server = guard.get_server(id).map_err(|e| e.to_string())?;
        endpoint_of(&server)
    };
    state
        .gateway
        .list_models(&endpoint)
        .await
        .map_err(|e| e.to_string())
}

// ---- MCP servers (v0.1.4) ---------------------------------------------------

/// The structural validation every MCP add/update runs before SQL: a local
/// server needs a command line and only `KEY=value` env lines; a remote
/// server needs a URL; the kind is one of the two the schema CHECK accepts.
/// The manager's transports re-run the env parse, so a row that ever got
/// stored always spawns cleanly.
fn validate_mcp_input(
    kind: &str,
    command: Option<&str>,
    env_vars: Option<&str>,
    url: Option<&str>,
) -> Result<(), String> {
    if kind != "local" && kind != "remote" {
        return Err(format!(
            "unknown MCP server kind `{kind}` — use local or remote"
        ));
    }
    match kind {
        "local" => {
            if command.map(str::trim).unwrap_or_default().is_empty() {
                return Err("a local MCP server needs a command".into());
            }
            crate::mcp::parse_env_lines(env_vars.unwrap_or_default())?;
        }
        _ => {
            if url.map(str::trim).unwrap_or_default().is_empty() {
                return Err("a remote MCP server needs a URL".into());
            }
        }
    }
    Ok(())
}

/// Creates an MCP server row. New servers start disabled — they connect
/// when the user (or the sign-in flow) enables them, never on add.
#[tauri::command]
pub fn add_mcp_server(
    state: State<'_, AppState>,
    name: String,
    kind: String,
    command: Option<String>,
    env_vars: Option<String>,
    url: Option<String>,
    api_key: Option<String>,
) -> CmdResult<McpServer> {
    let name = name.trim().to_string();
    if name.is_empty() {
        return Err("MCP server name is required".into());
    }
    validate_mcp_input(
        &kind,
        command.as_deref(),
        env_vars.as_deref(),
        url.as_deref(),
    )?;
    with_store(&state, |store| {
        store.create_mcp_server(
            &name,
            &kind,
            command.as_deref(),
            env_vars.as_deref(),
            url.as_deref(),
            api_key.as_deref(),
        )
    })
}

#[tauri::command]
pub fn list_mcp_servers(state: State<'_, AppState>) -> CmdResult<Vec<McpServer>> {
    with_store(&state, |store| store.list_mcp_servers())
}

/// Rewrites all editable fields and reconnects a server that is currently
/// enabled: the old handle is killed first, the fresh row races the connect
/// budget. A failing reconnect never fails the edit itself — the save is
/// done and the error surfaces as the server's status.
#[tauri::command]
pub async fn update_mcp_server(
    state: State<'_, AppState>,
    id: i64,
    name: String,
    kind: String,
    command: Option<String>,
    env_vars: Option<String>,
    url: Option<String>,
    api_key: Option<String>,
) -> CmdResult<McpServer> {
    let name = name.trim().to_string();
    if name.is_empty() {
        return Err("MCP server name is required".into());
    }
    validate_mcp_input(
        &kind,
        command.as_deref(),
        env_vars.as_deref(),
        url.as_deref(),
    )?;
    with_store(&state, |store| {
        store.update_mcp_server(
            id,
            &name,
            &kind,
            command.as_deref(),
            env_vars.as_deref(),
            url.as_deref(),
            api_key.as_deref(),
        )
    })?;
    let server = with_store(&state, |store| store.get_mcp_server(id))?;
    state.mcp.disconnect(id).await;
    if server.enabled {
        let _ = state.mcp.connect_one(&server).await;
    }
    Ok(server)
}

/// Deletes an MCP server: the live connection goes first, then the row.
#[tauri::command]
pub async fn delete_mcp_server(state: State<'_, AppState>, id: i64) -> CmdResult<()> {
    state.mcp.disconnect(id).await;
    with_store(&state, |store| store.delete_mcp_server(id))
}

/// Flips the enable toggle and drives the manager with it: enabling
/// connects, disabling disconnects (which clears the server's red-dot
/// state). A failing connect leaves the toggle on — the per-server error
/// status carries the failure and Retry picks it up.
#[tauri::command]
pub async fn set_mcp_server_enabled(
    state: State<'_, AppState>,
    id: i64,
    enabled: bool,
) -> CmdResult<McpServer> {
    with_store(&state, |store| store.set_mcp_server_enabled(id, enabled))?;
    let server = with_store(&state, |store| store.get_mcp_server(id))?;
    if enabled {
        let _ = state.mcp.connect_one(&server).await;
    } else {
        state.mcp.disconnect(id).await;
    }
    Ok(server)
}

/// The full status snapshot — per-server state, tool counts and error
/// messages — the red dots and the MCPs view render from.
#[tauri::command]
pub async fn mcp_status(state: State<'_, AppState>) -> CmdResult<McpStatusSnapshot> {
    Ok(state.mcp.snapshot().await)
}

/// Manual retry (or post-edit reconnect): the server flips back through
/// `connecting` and succeeds or errors within the connect budget. Unlike
/// the CRUD commands, the failure propagates — the Retry button shows it.
#[tauri::command]
pub async fn mcp_reconnect(state: State<'_, AppState>, server_id: i64) -> CmdResult<()> {
    let server = with_store(&state, |store| store.get_mcp_server(server_id))?;
    state.mcp.reconnect(&server).await
}

/// Runs the OAuth sign-in: browser authorization, loopback callback,
/// token exchange — then the tokens land on the row (plaintext at rest,
/// the `servers.api_key` precedent) and the server reconnects with them.
#[tauri::command]
pub async fn mcp_sign_in(state: State<'_, AppState>, server_id: i64) -> CmdResult<McpServer> {
    let server = with_store(&state, |store| store.get_mcp_server(server_id))?;
    let tokens = state.mcp.sign_in(&server).await?;
    with_store(&state, |store| {
        store.set_mcp_server_oauth(
            server_id,
            Some(&tokens.access),
            tokens.refresh.as_deref(),
            tokens.expires_at,
        )
    })?;
    let server = with_store(&state, |store| store.get_mcp_server(server_id))?;
    let _ = state.mcp.connect_one(&server).await;
    Ok(server)
}

// ---- Conversations & messages ----------------------------------------------

#[tauri::command]
pub fn create_conversation(state: State<'_, AppState>, title: Option<String>) -> CmdResult<Conversation> {
    with_store(&state, |store| store.create_conversation(title.as_deref()))
}

#[tauri::command]
pub fn list_conversations(state: State<'_, AppState>) -> CmdResult<Vec<Conversation>> {
    with_store(&state, |store| store.list_conversations())
}

#[tauri::command]
pub fn get_conversation(state: State<'_, AppState>, id: i64) -> CmdResult<Conversation> {
    with_store(&state, |store| store.get_conversation(id))
}

#[tauri::command]
pub fn rename_conversation(state: State<'_, AppState>, id: i64, title: String) -> CmdResult<()> {
    with_store(&state, |store| store.rename_conversation(id, &title))
}

#[tauri::command]
pub fn delete_conversation(state: State<'_, AppState>, id: i64) -> CmdResult<()> {
    with_store(&state, |store| store.delete_conversation(id))
}

#[tauri::command]
pub fn set_conversation_model(
    state: State<'_, AppState>,
    id: i64,
    server_id: Option<i64>,
    model_id: Option<String>,
) -> CmdResult<()> {
    with_store(&state, |store| {
        store.set_conversation_model(id, server_id, model_id.as_deref())
    })
}

/// Switches the conversation between Natural (chat), Agent and Brainstorm.
/// Going back to Natural keeps the agent pick — re-entering Agent mode
/// reuses it.
#[tauri::command]
pub fn set_conversation_mode(state: State<'_, AppState>, id: i64, mode: String) -> CmdResult<()> {
    with_store(&state, |store| store.set_conversation_mode(id, &mode))
}

/// Flips the per-conversation Unrestricted switch (v0.1.3 PO fix): on, every
/// send runs the old Unrestricted-mode semantics — full access, every gate
/// off — regardless of the mode; off, the mode's own gates stand.
#[tauri::command]
pub fn set_conversation_unrestricted(
    state: State<'_, AppState>,
    id: i64,
    unrestricted: bool,
) -> CmdResult<()> {
    with_store(&state, |store| {
        store.set_conversation_unrestricted(id, unrestricted)
    })
}

/// Expands a leading `~` against the given home directory (`None` keeps
/// the path untouched). Injectable so tests seed a fake home (precedent:
/// `cli_models_in_home`).
pub fn expand_home_in(path: &str, home: Option<&Path>) -> PathBuf {
    if let Some(home) = home {
        if path == "~" {
            return home.to_path_buf();
        }
        if let Some(rest) = path.strip_prefix("~/") {
            let mut expanded = home.to_path_buf();
            expanded.push(rest);
            return expanded;
        }
    }
    PathBuf::from(path)
}

/// Expands a leading `~` to the user's home directory.
fn expand_home(path: &str) -> PathBuf {
    expand_home_in(path, home_dir().as_deref())
}

/// Writes data-URL attachments to temp files so CLIs can consume them as
/// files (Codex `-i`, Claude via Read). Returns the written paths; a bad
/// payload is skipped rather than failing the send.
fn write_image_tempfiles(images: &[String]) -> Vec<PathBuf> {
    use base64::Engine;
    let mut paths = Vec::new();
    for (index, image) in images.iter().enumerate() {
        let Some((meta, payload)) = image.split_once(',') else {
            continue;
        };
        let extension = if meta.contains("image/jpeg") || meta.contains("image/jpg") {
            "jpg"
        } else if meta.contains("image/webp") {
            "webp"
        } else if meta.contains("image/gif") {
            "gif"
        } else {
            "png"
        };
        let Ok(bytes) = base64::engine::general_purpose::STANDARD.decode(payload.trim()) else {
            continue;
        };
        let path = std::env::temp_dir().join(format!("klepai-attach-{index}.{extension}"));
        if std::fs::write(&path, bytes).is_ok() {
            paths.push(path);
        }
    }
    paths
}

/// Saves one pasted screenshot to disk (pastes have no file of their own)
/// and returns its absolute path — the composer inserts that path into the
/// message so agent brains can open the file. Files picked from disk skip
/// this entirely: their real path goes into the message untouched.
#[tauri::command]
pub fn save_attachment(data_url: String) -> CmdResult<String> {
    use base64::Engine;
    let Some((meta, payload)) = data_url.split_once(',') else {
        return Err("not a data URL".into());
    };
    let extension = if meta.contains("image/jpeg") || meta.contains("image/jpg") {
        "jpg"
    } else if meta.contains("image/webp") {
        "webp"
    } else if meta.contains("image/gif") {
        "gif"
    } else {
        "png"
    };
    let bytes = base64::engine::general_purpose::STANDARD
        .decode(payload.trim())
        .map_err(|e| format!("bad image data: {e}"))?;
    let stamp = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|duration| duration.as_millis())
        .unwrap_or_default();
    let path = std::env::temp_dir().join(format!("pasted-image-{stamp}.{extension}"));
    std::fs::write(&path, bytes).map_err(|e| format!("cannot write attachment: {e}"))?;
    Ok(path.to_string_lossy().into_owned())
}

/// Writes a chat export produced in the webview to the user-picked path
/// (issue #25). The payload arrives base64-encoded so every byte survives
/// the JSON bridge — docx/odt/pdf bodies are binary.
#[tauri::command]
pub fn save_export(path: String, data_base64: String) -> CmdResult<String> {
    use base64::Engine;
    let bytes = base64::engine::general_purpose::STANDARD
        .decode(data_base64.trim())
        .map_err(|e| format!("bad export data: {e}"))?;
    std::fs::write(&path, bytes).map_err(|e| format!("cannot write export: {e}"))?;
    Ok(path)
}

/// Reads a picked file back as a data URL (issue #26): the native file
/// dialog only hands over paths, and the Natural-mode composer previews
/// images inline. Non-images are rejected — the composer lists those by
/// path instead.
#[tauri::command]
pub fn read_attachment_data_url(path: String) -> CmdResult<String> {
    use base64::Engine;
    let extension = std::path::Path::new(&path)
        .extension()
        .and_then(|ext| ext.to_str())
        .unwrap_or("")
        .to_ascii_lowercase();
    let mime = match extension.as_str() {
        "png" => "image/png",
        "jpg" | "jpeg" => "image/jpeg",
        "webp" => "image/webp",
        "gif" => "image/gif",
        _ => return Err("not a previewable image".into()),
    };
    let bytes = std::fs::read(&path).map_err(|e| format!("cannot read file: {e}"))?;
    Ok(format!(
        "data:{mime};base64,{}",
        base64::engine::general_purpose::STANDARD.encode(bytes)
    ))
}

/// Reads an image file back as a data URL (or `None` when unreadable).
fn image_data_url(path: &Path) -> Option<String> {
    use base64::Engine;
    let extension = path
        .extension()
        .and_then(|ext| ext.to_str())
        .map(|ext| ext.to_lowercase())?;
    let mime = match extension.as_str() {
        "jpg" | "jpeg" => "image/jpeg",
        "webp" => "image/webp",
        "gif" => "image/gif",
        "png" => "image/png",
        _ => return None,
    };
    let bytes = std::fs::read(path).ok()?;
    Some(format!(
        "data:{mime};base64,{}",
        base64::engine::general_purpose::STANDARD.encode(bytes)
    ))
}

/// Absolute image paths mentioned in the message text — the CLI-attachment
/// channel for paths the composer pasted.
fn extract_image_paths(text: &str) -> Vec<PathBuf> {
    const EXTENSIONS: [&str; 5] = ["png", "jpg", "jpeg", "webp", "gif"];
    let mut paths = Vec::new();
    for token in text.split_whitespace() {
        let token = token.trim_matches(|c| c == '"' || c == '\'' || c == ')');
        let Some(rest) = token.strip_prefix('/') else {
            continue;
        };
        let lowercase = rest.to_lowercase();
        if EXTENSIONS
            .iter()
            .any(|extension| lowercase.ends_with(extension))
        {
            let path = PathBuf::from(format!("/{rest}"));
            if path.is_file() && !paths.contains(&path) {
                paths.push(path);
            }
        }
    }
    paths
}

/// Configures an Agent conversation in one save: which brain runs and in
/// which project folder. The folder must exist; it is canonicalized so the
/// CLI always receives an absolute, symlink-resolved path. `agent_kind`
/// `None` means the brain is the conversation's server-model pin.
#[tauri::command]
pub fn set_conversation_agent(
    state: State<'_, AppState>,
    id: i64,
    agent_kind: Option<String>,
    project_path: String,
) -> CmdResult<()> {
    let kind = match agent_kind.as_deref() {
        None => None,
        Some(raw) => Some(AgentKind::parse(raw).map_err(|e| e.to_string())?),
    };
    let trimmed = project_path.trim();
    if trimmed.is_empty() {
        return Err("project folder must not be empty".into());
    }
    let expanded = expand_home(trimmed);
    let path = expanded
        .canonicalize()
        .map_err(|_| format!("Folder does not exist: {trimmed}"))?;
    if !path.is_dir() {
        return Err(format!("Not a folder: {}", path.display()));
    }
    with_store(&state, |store| {
        store.set_conversation_agent(id, kind, &path.to_string_lossy())
    })
}

/// Switches the conversation's brain without touching the mode: a server
/// model (`None`) or one of the headless CLIs.
#[tauri::command]
pub fn set_conversation_brain(
    state: State<'_, AppState>,
    id: i64,
    agent_kind: Option<String>,
) -> CmdResult<()> {
    let kind = match agent_kind.as_deref() {
        None => None,
        Some(raw) => Some(AgentKind::parse(raw).map_err(|e| e.to_string())?),
    };
    with_store(&state, |store| store.set_conversation_brain(id, kind))
}

/// Models offered for a CLI brain: the documented aliases plus whatever
/// the user's own config pins (settings.json for Claude, config.toml for
/// Codex) — so "detection" reflects what the CLI would actually run.
#[tauri::command]
pub fn list_cli_models(agent_kind: String) -> CmdResult<Vec<String>> {
    let kind = AgentKind::parse(&agent_kind).map_err(|e| e.to_string())?;
    let Some(home) = home_dir() else {
        return Ok(vec!["default".to_string()]);
    };
    Ok(cli_models_in_home(kind, &home))
}

/// The model scan itself, parameterized by the home directory: the command
/// runs it against the real home; tests seed a fake one, because a clean CI
/// runner has no ~/.codex history and the developer's home is not a fixture.
pub fn cli_models_in_home(kind: AgentKind, home: &Path) -> Vec<String> {
    let mut models = vec!["default".to_string()];
    let push = |models: &mut Vec<String>, model: &str| {
        if !model.is_empty() && !models.iter().any(|known| known == model) {
            models.push(model.to_string());
        }
    };
    match kind {
        AgentKind::ClaudeCode => {
            // The real model set lives in settings.json's env: the main
            // ANTHROPIC_MODEL plus every ANTHROPIC_DEFAULT_*_MODEL mapping
            // (custom proxies rename the built-in aliases entirely).
            let configured = std::fs::read_to_string(home.join(".claude/settings.json"))
                .ok()
                .and_then(|text| serde_json::from_str::<serde_json::Value>(&text).ok());
            if let Some(value) = configured {
                if let Some(env) = value.get("env").and_then(serde_json::Value::as_object) {
                    for (key, model) in env {
                        let is_model = key == "ANTHROPIC_MODEL"
                            || key.starts_with("ANTHROPIC_DEFAULT_");
                        if is_model {
                            if let Some(model) = model.as_str() {
                                push(&mut models, model);
                            }
                        }
                    }
                }
            }
        }
        AgentKind::Codex => {
            // Every `model = "…"` in config.toml — the top-level pick and
            // any profile overrides…
            if let Some(text) = std::fs::read_to_string(home.join(".codex/config.toml")).ok() {
                for line in text.lines() {
                    let line = line.trim();
                    if let Some(rest) = line.strip_prefix("model = \"") {
                        if let Some(end) = rest.rfind('"') {
                            push(&mut models, &rest[..end]);
                        }
                    }
                }
            }
            // …plus every model the user actually ran, recorded in the
            // history log and session rollouts ("model":"slug" JSON bits).
            let mut scan = |path: &Path| {
                // Session rollouts can carry non-UTF-8 bytes — scan the
                // lossy text instead of failing the whole file.
                if let Ok(bytes) = std::fs::read(path) {
                    let text = String::from_utf8_lossy(&bytes);
                    collect_json_string_values(&text, "model", &mut models);
                }
            };
            scan(&home.join(".codex/history.jsonl"));
            for dir in [".codex/sessions", ".codex/archived_sessions"] {
                let mut budget = 300i64;
                walk_jsonl_files(&home.join(dir), 0, &mut budget, &mut scan);
            }
        }
    }
    models
}

/// Pulls every `"key":"value"` string out of JSON text (sessions are JSONL;
/// a line-based parse is enough and tolerant of trailing junk).
fn collect_json_string_values(text: &str, key: &str, out: &mut Vec<String>) {
    let needle = format!("\"{key}\":\"");
    let mut search_from = 0;
    while let Some(start) = text[search_from..].find(&needle) {
        let value_start = search_from + start + needle.len();
        let Some(end) = text[value_start..].find('"') else {
            break;
        };
        let value = &text[value_start..value_start + end];
        if !value.is_empty() && !out.iter().any(|known| known == value) {
            out.push(value.to_string());
        }
        search_from = value_start + end;
    }
}

/// Depth-limited walk over `.jsonl` files, newest last (walk order is
/// alphabetical; the cap keeps huge histories cheap).
fn walk_jsonl_files(
    dir: &Path,
    depth: u8,
    budget: &mut i64,
    visit: &mut impl FnMut(&Path),
) {
    if depth > 5 || *budget <= 0 {
        return;
    }
    let Ok(entries) = std::fs::read_dir(dir) else {
        return;
    };
    for entry in entries.flatten() {
        if *budget <= 0 {
            return;
        }
        let path = entry.path();
        if path.is_dir() {
            walk_jsonl_files(&path, depth + 1, budget, visit);
        } else if path.extension().and_then(|ext| ext.to_str()) == Some("jsonl") {
            *budget -= 1;
            visit(&path);
        }
    }
}

/// One skill (or custom command) installed for an agent CLI.
#[derive(Debug, Clone, Serialize)]
pub struct SkillInfo {
    pub name: String,
    pub description: String,
}

/// Lists the skills/custom commands installed for an agent: its skills
/// folder (SKILL.md per directory), loose markdown command files, and any
/// plugin-provided skills under the CLI's plugin tree.
#[tauri::command]
pub fn list_agent_skills(agent_kind: String) -> CmdResult<Vec<SkillInfo>> {
    let kind = AgentKind::parse(&agent_kind).map_err(|e| e.to_string())?;
    let home = home_dir().ok_or("no home directory")?;
    let mut skills = Vec::new();
    match kind {
        AgentKind::ClaudeCode => {
            scan_skill_folders(&home.join(".claude/skills"), &mut skills);
            scan_command_files(&home.join(".claude/commands"), &mut skills);
            // Plugins ship skills too (marketplaces and versioned caches) —
            // this is where custom commands like /ask or /ship live.
            scan_skill_trees(&home.join(".claude/plugins"), &mut skills);
        }
        AgentKind::Codex => {
            scan_skill_folders(&home.join(".codex/skills"), &mut skills);
            scan_command_files(&home.join(".codex/prompts"), &mut skills);
            scan_skill_trees(&home.join(".codex/plugins"), &mut skills);
        }
    }
    skills.sort_by(|a, b| a.name.cmp(&b.name));
    skills.dedup_by(|a, b| a.name == b.name);
    Ok(skills)
}

const SKILL_SCAN_CAP: usize = 200;

/// Depth-limited walk for `SKILL.md` files; the skill's name is the folder
/// that holds the file.
fn scan_skill_trees(root: &Path, out: &mut Vec<SkillInfo>) {
    walk_skill_files(root, 0, out);
}

fn walk_skill_files(dir: &Path, depth: u8, out: &mut Vec<SkillInfo>) {
    if depth > 6 || out.len() >= SKILL_SCAN_CAP {
        return;
    }
    let Ok(entries) = std::fs::read_dir(dir) else {
        return;
    };
    for entry in entries.flatten() {
        let path = entry.path();
        if path.is_dir() {
            walk_skill_files(&path, depth + 1, out);
        } else if path.file_name().and_then(|name| name.to_str()) == Some("SKILL.md") {
            push_skill(&path, out);
        }
    }
}

/// Reads one SKILL.md: name from the parent folder, description from the
/// `description:` frontmatter line.
fn push_skill(skill_file: &Path, out: &mut Vec<SkillInfo>) {
    let Some(name) = skill_file
        .parent()
        .and_then(|dir| dir.file_name())
        .map(|name| name.to_string_lossy().into_owned())
    else {
        return;
    };
    let description = std::fs::read_to_string(skill_file)
        .ok()
        .and_then(|text| {
            text.lines().find_map(|line| {
                let value = line.trim().strip_prefix("description:")?;
                let value = value.trim();
                (!value.is_empty()).then(|| value.to_string())
            })
        })
        .unwrap_or_else(|| "Skill".to_string());
    out.push(SkillInfo {
        name,
        description: shorten_text(&description, 90),
    });
}

/// `<dir>/<name>/SKILL.md` with a `description:` frontmatter line.
fn scan_skill_folders(dir: &Path, out: &mut Vec<SkillInfo>) {
    let Ok(entries) = std::fs::read_dir(dir) else {
        return;
    };
    for entry in entries.flatten() {
        let path = entry.path();
        if !path.is_dir() {
            continue;
        }
        let Some(name) = path.file_name().map(|name| name.to_string_lossy().into_owned()) else {
            continue;
        };
        let description = std::fs::read_to_string(path.join("SKILL.md"))
            .ok()
            .and_then(|text| {
                text.lines().find_map(|line| {
                    let value = line.trim().strip_prefix("description:")?;
                    let value = value.trim();
                    (!value.is_empty()).then(|| value.to_string())
                })
            })
            .unwrap_or_else(|| "Skill".to_string());
        out.push(SkillInfo {
            name,
            description: shorten_text(&description, 90),
        });
    }
}

/// Loose `<stem>.md` command files.
fn scan_command_files(dir: &Path, out: &mut Vec<SkillInfo>) {
    let Ok(entries) = std::fs::read_dir(dir) else {
        return;
    };
    for entry in entries.flatten() {
        let path = entry.path();
        if path.extension().and_then(|ext| ext.to_str()) != Some("md") {
            continue;
        }
        let Some(name) = path.file_stem().map(|stem| stem.to_string_lossy().into_owned()) else {
            continue;
        };
        out.push(SkillInfo {
            name,
            description: "Custom command".to_string(),
        });
    }
}

fn shorten_text(text: &str, max: usize) -> String {
    if text.chars().count() <= max {
        text.to_string()
    } else {
        let cut: String = text.chars().take(max).collect();
        format!("{cut}…")
    }
}

// ---- Klepai skill library ------------------------------------------------------
//
// The SkillStore owns the library files; these are one-to-one adapters.
// Scope: Klepai skills reach server-model conversations only — nothing here is
// ever handed to Claude Code or Codex.

#[tauri::command]
pub fn import_skill(state: State<'_, AppState>, path: String) -> CmdResult<Skill> {
    let guard = state.store.lock().map_err(|_| "store lock poisoned")?;
    state
        .skills
        .import(&guard, Path::new(&path))
        .map_err(|e| e.to_string())
}

#[tauri::command]
pub fn list_skills(state: State<'_, AppState>) -> CmdResult<Vec<Skill>> {
    with_store(&state, |store| store.list_skills())
}

#[tauri::command]
pub fn set_skill_enabled(state: State<'_, AppState>, id: i64, enabled: bool) -> CmdResult<()> {
    with_store(&state, |store| store.set_skill_enabled(id, enabled))
}

#[tauri::command]
pub fn get_skill_content(state: State<'_, AppState>, id: i64) -> CmdResult<String> {
    let guard = state.store.lock().map_err(|_| "store lock poisoned")?;
    state.skills.content(&guard, id).map_err(|e| e.to_string())
}

#[tauri::command]
pub fn save_skill_content(state: State<'_, AppState>, id: i64, body: String) -> CmdResult<()> {
    let guard = state.store.lock().map_err(|_| "store lock poisoned")?;
    state
        .skills
        .save_content(&guard, id, &body)
        .map_err(|e| e.to_string())
}

#[tauri::command]
pub fn rename_skill(state: State<'_, AppState>, id: i64, name: String) -> CmdResult<()> {
    let guard = state.store.lock().map_err(|_| "store lock poisoned")?;
    state
        .skills
        .rename(&guard, id, &name)
        .map_err(|e| e.to_string())
}

#[tauri::command]
pub fn delete_skill(state: State<'_, AppState>, id: i64) -> CmdResult<()> {
    let guard = state.store.lock().map_err(|_| "store lock poisoned")?;
    state.skills.delete(&guard, id).map_err(|e| e.to_string())
}

#[tauri::command]
pub fn list_messages(state: State<'_, AppState>, conversation_id: i64) -> CmdResult<Vec<Message>> {
    with_store(&state, |store| store.list_messages(conversation_id))
}

// ---- Settings ----------------------------------------------------------------

#[tauri::command]
pub fn get_settings(state: State<'_, AppState>) -> CmdResult<Settings> {
    with_store(&state, |store| store.get_settings())
}

#[tauri::command]
pub fn set_default_model(
    state: State<'_, AppState>,
    server_id: Option<i64>,
    model_id: Option<String>,
) -> CmdResult<()> {
    with_store(&state, |store| {
        store.set_default_model(server_id, model_id.as_deref())
    })
}

/// Sets (or clears) the app-wide default system prompt. An empty string
/// means "no default prompt".
#[tauri::command]
pub fn set_default_system_prompt(
    state: State<'_, AppState>,
    prompt: Option<String>,
) -> CmdResult<()> {
    with_store(&state, |store| {
        let prompt = prompt.as_deref().map(str::trim).filter(|s| !s.is_empty());
        store.set_default_system_prompt(prompt)
    })
}

// ---- Streamed chat -----------------------------------------------------------

/// Events pushed to the UI while a generation is running. The tag lands in
/// the `type` field of the JSON payload.
#[derive(Debug, Clone, Serialize)]
#[serde(tag = "type", rename_all = "snake_case")]
pub enum ChatStreamEvent {
    UserMessage { id: i64, content: String, images: Vec<String>, skill_name: Option<String> },
    /// Canonical history after a store-side rewrite (edit truncation,
    /// regenerate removal) — the UI mirrors it wholesale.
    History { messages: Vec<Message> },
    /// Sent as soon as the generation is registered. Carries the id the UI
    /// needs for `stop_generation` — the command itself only returns after
    /// the whole stream, so without this event Stop could never fire
    /// mid-stream.
    Started { generation_id: u64 },
    Thinking { text: String },
    Content { text: String },
    /// Agent streams: a new collapsible activity block opens.
    ActivityStart { title: String },
    /// Agent streams: detail appended to the most recent activity block.
    ActivityAppend { detail: String },
    /// Agent streams: the most recent activity block gets a new title.
    ActivityRetitle { title: String },
    /// Agent streams: the open activity block is complete.
    ActivityEnd,
    /// The agent asked to run something that needs the user's decision
    /// (issue #28). No matching standing rule — the UI shows the three
    /// allow buttons; the answer travels back through `respond_permission`.
    PermissionRequest {
        request_id: String,
        tool_name: String,
        target: String,
        input_json: String,
    },
    TitleChanged { title: String },
    Done { message_id: i64, content: String, thinking: String, aborted: bool },
    /// Agent runs end with a full `History` push plus this marker — a chat
    /// `Done` appends exactly one message, an agent run persists many
    /// segments, so the UI reloads instead of appending.
    AgentDone { aborted: bool, error: Option<String> },
    /// The agent's CLI went silent mid-run (see `agent::AgentEvent::Stalled`)
    /// — the UI nudges the user toward Stop instead of an endless spinner.
    Stalled { seconds: u64 },
    /// A worktree run ended (issues #40/#41): `changes` — the branch holds
    /// an auto-commit and the UI must ask merge-back ([Merge into project] /
    /// [Keep branch]); `clean` — nothing to merge, informational only (the
    /// copy and its branch are already gone).
    WorktreeFinished {
        status: String,
        branch: String,
        path: String,
        summary: String,
    },
    Error { message: String },
}

/// Resolves which server/model a conversation should use: the conversation's
/// own pin, falling back to the Settings defaults. Public so integration
/// tests can drive the exact mapping the send pipeline uses.
pub fn resolve_target(
    store: &Store,
    conversation_id: i64,
) -> crate::store::Result<(Endpoint, String, ChatOptions)> {
    let conversation = store.get_conversation(conversation_id)?;
    // A CLI brain has no server target — the chat commands must never
    // silently answer from a server model instead.
    if let Some(kind) = conversation.agent_kind.as_deref() {
        let label = match kind {
            "codex" => "Codex",
            _ => "Claude Code",
        };
        return Err(crate::store::StoreError::Sqlite(
            rusqlite::Error::InvalidParameterName(format!(
                "this conversation's brain is {label} — switch Brain to 'Server model' in Details to chat with your models"
            )),
        ));
    }
    let settings = store.get_settings()?;

    let server = match conversation.server_id.or(settings.default_server_id) {
        Some(server_id) => store.get_server(server_id)?,
        None => {
            return Err(crate::store::StoreError::Sqlite(
                rusqlite::Error::InvalidParameterName(
                    "no server selected — add one in Settings → Servers".into(),
                ),
            ))
        }
    };
    let model = match conversation
        .model_id
        .clone()
        .or(settings.default_model_id.clone())
    {
        Some(model) => model,
        None => {
            return Err(crate::store::StoreError::Sqlite(
                rusqlite::Error::InvalidParameterName(
                    "no model selected — pick one in the Details panel".into(),
                ),
            ))
        }
    };

    let options = ChatOptions {
        // The conversation's own prompt; "Use default" (None) falls back to
        // the app-wide default system prompt from Settings.
        system_prompt: conversation
            .system_prompt
            .clone()
            .or_else(|| settings.default_system_prompt.clone()),
        temperature: conversation.temperature,
        context_len: conversation.context_len,
        // Reasoning is always on — a product decision, not a toggle.
        thinking: true,
    };
    Ok((endpoint_of(&server), model, options))
}

/// Skills injection — the one mapping every server-model request goes
/// through (issue #34): prompts carry only the enabled set's index cards;
/// a server brain with tools reads the full text on demand via the
/// `read_skill` tool. A one-shot invoked skill from the `/` palette joins
/// as direct content on this one request regardless of the toggle. In
/// Brainstorm mode (`brainstorm`, v0.1.3 issue #70) the bundled pipeline's
/// index block joins after the user-skills block — unconditionally, no
/// skill setting can suppress it; non-Brainstorm prompts are untouched.
/// An empty result leaves the prompt untouched.
pub fn apply_skill_injection(
    store: &Store,
    skills: &SkillStore,
    options: &mut ChatOptions,
    skill_id: Option<i64>,
    brainstorm: bool,
) -> crate::skills::Result<()> {
    let mut block = skills::index_block(&skills.enabled_cards(store)?);
    if let Some(id) = skill_id {
        let prompt = skills.skill_prompt(store, id)?;
        let one_shot = skills::prompt_block(std::slice::from_ref(&prompt));
        if block.is_empty() {
            block = one_shot;
        } else {
            block.push('\n');
            block.push_str(&one_shot);
        }
    }
    if brainstorm {
        let bundled = skills::bundled_index_block(&skills.bundled_cards(), false);
        if block.is_empty() {
            block = bundled;
        } else {
            block.push('\n');
            block.push_str(&bundled);
        }
    }
    options.system_prompt = skills::with_skill_block(options.system_prompt.take(), &block);
    // The UI-directives hint rides on every server-model request too (issue #22).
    options.system_prompt = Some(with_ui_hint(options.system_prompt.take().unwrap_or_default()));
    Ok(())
}

/// Sends a user message and streams the assistant reply over `channel`.
///
/// Order of operations: persist the user message first (auto-titling from it
/// if this is the first one), then stream, then persist the assistant message
/// once — including the partial content of an aborted or failed stream, so
/// state stays consistent whatever happens. Sending also prunes the previous
/// answer's variant ring (issue #46): the displayed variant's text stays as
/// the message (the anchor row mirrors it), the kept rows go, and the
/// database stays clean at send time rather than lazily.
#[tauri::command]
pub async fn send_message(
    state: State<'_, AppState>,
    conversation_id: i64,
    content: String,
    images: Vec<String>,
    skill_id: Option<i64>,
    channel: Channel<ChatStreamEvent>,
) -> CmdResult<u64> {
    // 1. Persist the user message first (auto-titling from it if this is the
    //    first one); the target itself is resolved by `stream_reply` from the
    //    persisted state (store lock held only here — never across the await).
    //    An invoked skill's name lands on the message row as display metadata.
    let (user_message, title_changed) = {
        let guard = state.store.lock().map_err(|_| "store lock poisoned")?;
        let skill_name = match skill_id {
            Some(id) => {
                let skill = guard.get_skill(id).map_err(|e| e.to_string())?;
                if !skill.enabled {
                    return Err(format!(
                        "skill “{}” is disabled — enable it in Settings → Skills first",
                        skill.name
                    ));
                }
                Some(skill.name)
            }
            None => None,
        };
        let user_message = guard
            .insert_message_full(
                conversation_id,
                "user",
                &content,
                None,
                &images,
                skill_name.as_deref(),
            )
            .map_err(|e| e.to_string())?;
        let title_changed = guard
            .maybe_autotitle(conversation_id, &content)
            .map_err(|e| e.to_string())?;
        // The follow-up exists, so the previous answer's kept attempts go
        // (issue #46) — pruning is silent by decision: no recover affordance,
        // the displayed variant lives on as the message itself.
        guard.prune_variants(conversation_id).map_err(|e| e.to_string())?;
        guard.touch_conversation(conversation_id).map_err(|e| e.to_string())?;
        (user_message, title_changed)
    };

    let _ = channel.send(ChatStreamEvent::UserMessage {
        id: user_message.id,
        content: user_message.content.clone(),
        images: user_message.images.clone(),
        skill_name: user_message.skill_name.clone(),
    });
    if title_changed {
        let title = {
            let guard = state.store.lock().map_err(|_| "store lock poisoned")?;
            guard.get_conversation(conversation_id).map_err(|e| e.to_string())?.title
        };
        let _ = channel.send(ChatStreamEvent::TitleChanged { title });
    }

    stream_reply(&state, conversation_id, skill_id, None, &channel).await
}

/// Streams an assistant reply for the conversation's history as stored and
/// persists it. Shared by send / regenerate / edit — all three converge on
/// "history as stored → one streamed assistant message appended", so control
/// actions reuse the exact same send/stream path. Only an explicit send can
/// carry a one-shot skill; control actions inject the enabled set alone.
///
/// `anchor` is set by regenerate (issues #43/#45): the reply then joins the
/// anchor's variant ring instead of appending a new row, and the anchor
/// mirrors the visible variant — while the request itself still streams from
/// the same context the original send had (the anchor's own previous answer
/// is excluded from the turns).
async fn stream_reply(
    state: &State<'_, AppState>,
    conversation_id: i64,
    skill_id: Option<i64>,
    anchor: Option<&Message>,
    channel: &Channel<ChatStreamEvent>,
) -> CmdResult<u64> {
    // 1. Resolve the target from the (already persisted) state, then merge
    //    the skills block into the system prompt. A regenerate click also
    //    files the displaced answer as variant 1 here — before anything can
    //    fail, so the old answer is never lost.
    let (endpoint, model, options) = {
        let guard = state.store.lock().map_err(|_| "store lock poisoned")?;
        let (endpoint, model, mut options) =
            resolve_target(&guard, conversation_id).map_err(|e| e.to_string())?;
        let brainstorm =
            guard.get_conversation(conversation_id).map_err(|e| e.to_string())?.mode == "brainstorm";
        apply_skill_injection(&guard, &state.skills, &mut options, skill_id, brainstorm)
            .map_err(|e| e.to_string())?;
        if let Some(anchor) = anchor {
            guard
                .ensure_anchor_variant(anchor, Some(&model))
                .map_err(|e| e.to_string())?;
        }
        (endpoint, model, options)
    };

    // 2. Build the request context from full history. The anchor's own
    //    previous answer stays out — a regeneration retries from the same
    //    turns the original send had.
    let turns: Vec<ChatTurn> = {
        let guard = state.store.lock().map_err(|_| "store lock poisoned")?;
        guard
            .list_messages(conversation_id)
            .map_err(|e| e.to_string())?
            .into_iter()
            .filter(|m| m.role != "tool" && anchor.map_or(true, |a| m.id != a.id))
            .map(|m| ChatTurn {
                role: m.role,
                content: m.content,
                images: m.images,
            })
            .collect()
    };

    // 3. Register the abort handle and stream.
    let generation_id = state.next_generation.fetch_add(1, Ordering::SeqCst);
    let abort = AbortFlag::new();
    state
        .generations
        .lock()
        .map_err(|_| "generation lock poisoned")?
        .insert(generation_id, abort.clone());
    // Tell the UI the id immediately — Stop must work mid-stream.
    let _ = channel.send(ChatStreamEvent::Started { generation_id });

    // MCP tools in every mode (v0.1.4, issue #79): a natural send with
    // connected MCP servers runs the same gated tool loop the agent
    // pipeline uses — the advertised set is the MCP tools alone, so nothing
    // on this machine runs without the composer's Allow/Deny. With zero
    // connected servers the plain streamed chat below runs exactly as
    // before. (A regenerate keeps the plain path: it re-answers the stored
    // history through the variant ring.)
    let mcp_tools = state.mcp.tool_specs().await;
    if anchor.is_none() && mcp_tools.as_array().is_some_and(|list| !list.is_empty()) {
        let unrestricted = {
            let guard = state.store.lock().map_err(|_| "store lock poisoned")?;
            guard
                .get_conversation(conversation_id)
                .map_err(|e| e.to_string())?
                .unrestricted
        };
        let (content, loop_images) = match turns.last() {
            Some(last) => (last.content.clone(), last.images.clone()),
            None => (String::new(), Vec::new()),
        };
        let cwd = home_dir().unwrap_or_else(std::env::temp_dir);
        return match server_brain_loop(
            state,
            conversation_id,
            unrestricted,
            ToolScope::Natural,
            &cwd,
            &content,
            &loop_images,
            skill_id,
            &abort,
            channel,
        )
        .await
        {
            Ok(segments) => {
                let messages = persist_loop_segments(state, conversation_id, &segments)?;
                let _ = channel.send(ChatStreamEvent::History { messages });
                let _ = channel.send(ChatStreamEvent::AgentDone {
                    aborted: abort.is_aborted(),
                    error: None,
                });
                if !abort.is_aborted() {
                    emit_lifecycle(state, conversation_id, "finished", None);
                }
                Ok(generation_id)
            }
            Err(message) => {
                let _ = channel.send(ChatStreamEvent::Error { message: message.clone() });
                emit_lifecycle(state, conversation_id, "error", Some(message.clone()));
                Err(message)
            }
        };
    }

    let outcome = state
        .gateway
        .chat(
            &endpoint,
            &model,
            &turns,
            &options,
            &abort,
            |event| {
                let _ = channel.send(match event {
                    ChatEvent::Thinking { text } => ChatStreamEvent::Thinking { text },
                    ChatEvent::Content { text } => ChatStreamEvent::Content { text },
                });
            },
        )
        .await;

    state
        .generations
        .lock()
        .map_err(|_| "generation lock poisoned")?
        .remove(&generation_id);

    // 4. Persist the answer. A send/edit appends a new row as before; a
    //    regeneration appends to the anchor's variant ring and mirrors the
    //    visible variant into the anchor row instead (issues #43/#45). The
    //    resolved model id rides along so every variant carries its label.
    //    A pre-stream gateway error never reaches this point — the anchor
    //    keeps its previous answer as the visible variant, nothing is lost.
    let outcome = match outcome {
        Ok(outcome) => outcome,
        Err(error) => {
            let _ = channel.send(ChatStreamEvent::Error {
                message: error.to_string(),
            });
            emit_lifecycle(
                state,
                conversation_id,
                "error",
                Some(error.to_string()),
            );
            return Err(error.to_string());
        }
    };

    let message_id = {
        let guard = state.store.lock().map_err(|_| "store lock poisoned")?;
        let thinking = if outcome.thinking.is_empty() {
            None
        } else {
            Some(outcome.thinking.as_str())
        };
        match anchor {
            Some(anchor_message) => {
                // A zero-content abort keeps nothing: the ring and the
                // anchor stay exactly as they were.
                guard
                    .append_variant(
                        anchor_message,
                        &outcome.content,
                        thinking,
                        Some(&model),
                        outcome.aborted,
                    )
                    .map_err(|e| e.to_string())?;
                anchor_message.id
            }
            None => {
                let message = guard
                    .insert_message_full(
                        conversation_id,
                        "assistant",
                        &outcome.content,
                        thinking,
                        &[],
                        None,
                    )
                    .map_err(|e| e.to_string())?;
                // A stopped first attempt is evidence too (issue #45): the
                // partial content lands as the anchor's first variant.
                if outcome.aborted {
                    guard
                        .append_variant(&message, &outcome.content, thinking, Some(&model), true)
                        .map_err(|e| e.to_string())?;
                }
                message.id
            }
        }
    };

    let _ = channel.send(ChatStreamEvent::Done {
        message_id,
        content: outcome.content.clone(),
        thinking: outcome.thinking.clone(),
        aborted: outcome.aborted,
    });
    // A user stop is the user's own act — it never notifies (v0.1.1); a
    // natural completion does.
    if !outcome.aborted {
        emit_lifecycle(state, conversation_id, "finished", None);
    }
    Ok(generation_id)
}

/// Sends the user's message through the conversation's brain. A CLI brain
/// (Claude Code, Codex) streams its work as text plus activity blocks; a
/// server-model brain in Agent mode drives a local tool loop (function
/// calling executed on this machine). Natural mode never grants computer
/// access: CLI brains run read-only, server brains run plain chat.
///
/// The whole prior conversation travels as context, so switching between
/// Natural and Agent mid-thread keeps the story intact for either brain.
#[tauri::command]
pub async fn send_agent_message(
    state: State<'_, AppState>,
    conversation_id: i64,
    content: String,
    images: Vec<String>,
    skill_id: Option<i64>,
    collision_choice: Option<String>,
    channel: Channel<ChatStreamEvent>,
) -> CmdResult<u64> {
    // 1. Read-only phase: which brain, which access, which folder — plus the
    //    titles of every conversation currently running, so a collision
    //    refusal can name the blocker. Nothing persists yet: a refused send
    //    must not leave a message behind.
    let runs_snapshot = state
        .runs
        .lock()
        .map_err(|_| "runs lock poisoned")?
        .clone();
    let (kind, model, access, unrestricted, brainstorm, project_path, blocker_titles) = {
        let guard = state.store.lock().map_err(|_| "store lock poisoned")?;
        let conversation = guard
            .get_conversation(conversation_id)
            .map_err(|e| e.to_string())?;
        let kind = match conversation.agent_kind.as_deref() {
            Some(raw) => Some(AgentKind::parse(raw).map_err(|e| e.to_string())?),
            None => None,
        };
        // The state the send started under decides this whole run — a
        // mid-stream switch takes effect from the next message. Brainstorm
        // (v0.1.3) extends Agent: full access, same permission gates. The
        // Unrestricted switch (v0.1.3 PO fix — no longer a mode value)
        // overrides both: on, the run gets the old Unrestricted-mode
        // semantics — full access, every gate off — whatever the mode says.
        let unrestricted = conversation.unrestricted;
        let brainstorm = conversation.mode == "brainstorm";
        let access = if unrestricted {
            crate::agent::AgentAccess::Unrestricted
        } else {
            match conversation.mode.as_str() {
                "agent" | "brainstorm" => crate::agent::AgentAccess::Full,
                _ => crate::agent::AgentAccess::ReadOnly,
            }
        };
        let blocker_titles: HashMap<i64, String> = runs_snapshot
            .keys()
            .filter_map(|id| {
                guard
                    .get_conversation(*id)
                    .ok()
                    .map(|conversation| (*id, conversation.title.clone()))
            })
            .collect();
        (
            kind,
            conversation.model_id.clone(),
            access,
            unrestricted,
            brainstorm,
            conversation.project_path.clone(),
            blocker_titles,
        )
    };

    // 2. The working folder — the collision chokepoint (issues #38–#41).
    //    Agent mode resolves the worktree override, asks the registry and
    //    applies the dialog's decision; a send under collision without a
    //    choice is refused before anything persists. Natural mode (read
    //    -only) runs in the home directory and never participates.
    let blocker_title = |id: i64| blocker_titles.get(&id).cloned();
    let (cwd, in_worktree) = resolve_send_cwd(
        home_dir(),
        access,
        project_path.as_deref(),
        conversation_id,
        &runs_snapshot,
        &state.worktrees,
        &blocker_title,
        collision_choice.as_deref(),
    )
    .await?;

    // 3. Persist the prompt (store lock held only here — never across an
    //    await). The skills block (enabled set + one-shot) is assembled in
    //    the same lock.
    let (user_message, title_changed, history, skills_block) = {
        let guard = state.store.lock().map_err(|_| "store lock poisoned")?;
        let skill_name = match skill_id {
            Some(id) => {
                let skill = guard.get_skill(id).map_err(|e| e.to_string())?;
                if !skill.enabled {
                    return Err(format!(
                        "skill “{}” is disabled — enable it in Settings → Skills first",
                        skill.name
                    ));
                }
                Some(skill.name)
            }
            None => None,
        };
        let user_message = guard
            .insert_message_full(
                conversation_id,
                "user",
                &content,
                None,
                &images,
                skill_name.as_deref(),
            )
            .map_err(|e| e.to_string())?;
        let title_changed = guard
            .maybe_autotitle(conversation_id, &content)
            .map_err(|e| e.to_string())?;
        guard
            .touch_conversation(conversation_id)
            .map_err(|e| e.to_string())?;
        // First send in a fresh Brainstorm conversation starts the pipeline
        // unprompted (v0.1.3, source plan Q15): the app itself sets the
        // phase — no marker involved. A later send never resets it.
        if brainstorm {
            let phase = guard
                .get_conversation(conversation_id)
                .map_err(|e| e.to_string())?
                .brainstorm_phase;
            if phase.is_none() {
                guard
                    .set_brainstorm_phase(conversation_id, Some("ask"))
                    .map_err(|e| e.to_string())?;
            }
        }
        let history = guard
            .list_messages(conversation_id)
            .map_err(|e| e.to_string())?;
        // Enabled skills ride on every agent send as index cards only — the
        // CLI reads a skill's full text on demand by opening the listed
        // library file; the one-shot joins as direct content (issue #34).
        // In Brainstorm mode to a CLI brain (v0.1.3, issue #70), the bundled
        // pipeline's materialized files join after the user-skills block —
        // unconditionally, no skill setting can suppress it. Materialization
        // runs before the prompt is built and a failure fails the send:
        // a prompt without the pipeline skills must never go out.
        let skills_block = {
            let mut block = skills::cli_index_block(
                &state.skills.enabled_cards(&guard).map_err(|e| e.to_string())?,
            );
            if let Some(id) = skill_id {
                let prompt = state
                    .skills
                    .skill_prompt(&guard, id)
                    .map_err(|e| e.to_string())?;
                let one_shot = skills::prompt_block(std::slice::from_ref(&prompt));
                if block.is_empty() {
                    block = one_shot;
                } else {
                    block.push('\n');
                    block.push_str(&one_shot);
                }
            }
            if brainstorm && kind.is_some() {
                let bundled_cards = state
                    .skills
                    .materialize_bundled()
                    .map_err(|e| {
                        format!("cannot materialize the bundled brainstorm skills: {e}")
                    })?;
                let bundled = skills::bundled_index_block(&bundled_cards, true);
                if block.is_empty() {
                    block = bundled;
                } else {
                    block.push('\n');
                    block.push_str(&bundled);
                }
            }
            block
        };
        (
            user_message,
            title_changed,
            history,
            skills_block,
        )
    };

    let _ = channel.send(ChatStreamEvent::UserMessage {
        id: user_message.id,
        content: user_message.content.clone(),
        images: user_message.images.clone(),
        skill_name: user_message.skill_name.clone(),
    });
    if title_changed {
        let title = {
            let guard = state.store.lock().map_err(|_| "store lock poisoned")?;
            guard
                .get_conversation(conversation_id)
                .map_err(|e| e.to_string())?
                .title
        };
        let _ = channel.send(ChatStreamEvent::TitleChanged { title });
    }

    // 2. Register the stop signal and run the brain.
    let generation_id = state.next_generation.fetch_add(1, Ordering::SeqCst);
    let abort = AbortFlag::new();
    state
        .generations
        .lock()
        .map_err(|_| "generation lock poisoned")?
        .insert(generation_id, abort.clone());
    // Collision registry (issues #38–#41): agent-mode runs are visible
    // while they work; natural-mode (read-only) runs never participate.
    // Unrestricted joins exactly like Agent (issue #62).
    if access.grants_writes() {
        state
            .runs
            .lock()
            .map_err(|_| "runs lock poisoned")?
            .insert(
                conversation_id,
                collision::ActiveRun {
                    cwd: cwd.clone(),
                    agent_kind: kind,
                    generation_id,
                },
            );
    }
    let _ = channel.send(ChatStreamEvent::Started { generation_id });

    let run = async {
        match kind {
            Some(kind) => {
                let mut prompt = transcript_prompt(&history, &content);
                if !skills_block.is_empty() {
                    prompt = crate::agent::prompt_with_skills(&prompt, &skills_block);
                }
                // The UI-directives hint teaches the CLI brain Klepai's
                // renderable blocks (issue #22).
                prompt = with_ui_hint(prompt);
                // The tools hint keeps the Claude Code brain from talking
                // itself out of its core tools (CLI 2.1.306 regression).
                prompt = with_tools_hint(kind, prompt);
                // Two attachment channels: data URLs land in temp files, and
                // paths pasted into the message text are picked up as-is.
                let data_url_files = write_image_tempfiles(&images);
                let mut image_files = data_url_files.clone();
                image_files.extend(extract_image_paths(&content));
                if kind == AgentKind::ClaudeCode && !data_url_files.is_empty() {
                    // Claude has no image flag — temp-file paths ride in the
                    // prompt and the CLI opens them with its Read tool.
                    prompt.push_str(
                        "\n\nThe user attached these image files — open them with your Read tool:\n",
                    );
                    for file in &data_url_files {
                        prompt.push_str(&format!("{}\n", file.display()));
                    }
                }
                let mut adapter = adapter_for(kind);
                let stdin = StdinHandle::default();
                let permission_stdin = stdin.clone();
                AgentRunner::run(
                    adapter.as_mut(),
                    &cwd,
                    &prompt,
                    access,
                    model.as_deref(),
                    &image_files,
                    &abort,
                    &stdin,
                    |event| {
                        let mapped: Option<ChatStreamEvent> = match event {
                            AgentEvent::TextDelta { text } => {
                                Some(ChatStreamEvent::Content { text })
                            }
                            AgentEvent::ActivityStart { title } => {
                                Some(ChatStreamEvent::ActivityStart { title })
                            }
                            AgentEvent::ActivityAppend { detail } => {
                                Some(ChatStreamEvent::ActivityAppend { detail })
                            }
                            AgentEvent::ActivityRetitle { title } => {
                                Some(ChatStreamEvent::ActivityRetitle { title })
                            }
                            AgentEvent::ActivityEnd => Some(ChatStreamEvent::ActivityEnd),
                            AgentEvent::PermissionRequest {
                                request_id,
                                tool_name,
                                input_json,
                            } => {
                                let target = permission_target(&tool_name, &input_json);
                                if unrestricted {
                                    // Belt-and-braces (issue #62): a bypass
                                    // -flagged CLI is not expected to ask at
                                    // all; if one ever does, the answer is a
                                    // silent yes — no rules consulted, no ask
                                    // surfaced, no `needs_input` fired.
                                    crate::agent::agent_log(&format!(
                                        "permission auto-allow (unrestricted) request_id={request_id} tool={tool_name} target={target}"
                                    ));
                                    permission_stdin.write_line(&control_response_line(
                                        &request_id, true, &input_json,
                                    ));
                                    None
                                } else {
                                    // A standing rule answers without the ask
                                    // ever reaching the user; otherwise the UI
                                    // shows the allow buttons and the decision
                                    // comes back through `respond_permission`.
                                    let rules = {
                                        let guard =
                                            state.store.lock().expect("store lock");
                                        guard.rules_for_conversation(conversation_id)
                                    };
                                    match rules {
                                        Ok(ref rules)
                                            if auto_allowed(rules, &tool_name, &target) =>
                                        {
                                            crate::agent::agent_log(&format!(
                                                "permission auto-allow (rule) request_id={request_id} tool={tool_name} target={target}"
                                            ));
                                            permission_stdin.write_line(&control_response_line(
                                                &request_id, true, &input_json,
                                            ));
                                            None
                                        }
                                        _ => {
                                            state
                                                .permissions
                                                .lock()
                                                .expect("permission lock")
                                                .insert(
                                                    request_id.clone(),
                                                    PendingPermission::Cli {
                                                        stdin: permission_stdin.clone(),
                                                        input_json,
                                                        tool_name: tool_name.clone(),
                                                        conversation_id,
                                                    },
                                                );
                                            // The conversation now waits on the
                                            // user — background listeners learn
                                            // it here (v0.1.1).
                                            emit_lifecycle(
                                                &state,
                                                conversation_id,
                                                "needs_input",
                                                None,
                                            );
                                            Some(ChatStreamEvent::PermissionRequest {
                                                request_id,
                                                tool_name,
                                                target,
                                                input_json: String::new(),
                                            })
                                        }
                                    }
                                }
                            }
                            // The runner folds Failed events into the outcome.
                            AgentEvent::Failed { .. } => Some(ChatStreamEvent::ActivityEnd),
                            // Silence watchdog — rides to the UI as-is.
                            AgentEvent::Stalled { seconds } => {
                                Some(ChatStreamEvent::Stalled { seconds })
                            }
                            // Turn boundary — the runner closed stdin, the
                            // UI learns nothing new.
                            AgentEvent::TurnEnd => None,
                        };
                        if let Some(event) = mapped {
                            let _ = channel.send(event);
                        }
                    },
                )
                .await
                .map(|outcome| (outcome.segments, outcome.error, outcome.aborted))
                .map_err(|error| error.to_string())
            }
            None if access.grants_writes() => {
                // Image paths pasted into the message become real images
                // for vision-capable server models too.
                let mut loop_images = images.clone();
                for path in extract_image_paths(&content) {
                    if let Some(data_url) = image_data_url(&path) {
                        loop_images.push(data_url);
                    }
                }
                run_tool_loop(
                    &state,
                    conversation_id,
                    unrestricted,
                    &cwd,
                    &content,
                    &loop_images,
                    skill_id,
                    &abort,
                    &channel,
                )
                    .await
                    .map(|segments| (segments, None::<String>, false))
            }
            // Natural mode with a server brain never routes here — the
            // composer sends those through send_message.
            None => Err("server models chat through the Natural composer".into()),
        }
    }
    .await;

    state
        .generations
        .lock()
        .map_err(|_| "generation lock poisoned")?
        .remove(&generation_id);
    // The run ended — finish, abort or error alike — the conversation is no
    // longer "working somewhere" (issue #38 registry lifecycle).
    if access.grants_writes() {
        state
            .runs
            .lock()
            .map_err(|_| "runs lock poisoned")?
            .remove(&conversation_id);
    }

    let (segments, error, aborted) = match run {
        Ok(result) => result,
        Err(message) => {
            // Spawn-level failures (missing CLI, connect errors) persist
            // nothing; the error text carries the guidance itself.
            let _ = channel.send(ChatStreamEvent::Error { message: message.clone() });
            emit_lifecycle(&state, conversation_id, "error", Some(message.clone()));
            return Err(message);
        }
    };

    // 3. Persist every segment in order: text → assistant messages,
    //    activity blocks → `tool` messages with a JSON payload the UI
    //    unpacks into collapsible blocks.
    let messages = persist_loop_segments(&state, conversation_id, &segments)?;
    let _ = channel.send(ChatStreamEvent::History { messages });

    // Phase lifecycle (v0.1.3, issue #71): the completed run's final text
    // may advance the pipeline. Both completion paths — the CLI runner and
    // the server tool loop — converge on these persisted segments, so one
    // scan here covers both. Only brainstorm conversations scan: the marker
    // string a user pasted into any other conversation never changes a
    // phase, and a marker-free reply changes nothing (side questions).
    if brainstorm {
        let final_text = segments
            .iter()
            .filter_map(|segment| match segment {
                Segment::Text(text) => Some(text.as_str()),
                Segment::Activity { .. } => None,
            })
            .collect::<Vec<_>>()
            .join("\n\n");
        apply_brainstorm_marker(&state, conversation_id, &final_text);
    }

    // A worktree run closes the loop (issues #40/#41): auto-commit the
    // branch, then tell the UI whether anything landed. A git failure here
    // surfaces through AgentDone's error — the run's own work is already
    // persisted, so the command itself does not fail.
    let mut worktree_error: Option<String> = None;
    if in_worktree {
        let main_dir = expand_home(project_path.as_deref().unwrap_or_default());
        if let Err(message) =
            finish_worktree_run(&state, conversation_id, &main_dir, &cwd, &channel).await
        {
            crate::agent::agent_log(&format!("worktree merge-back failed: {message}"));
            worktree_error = Some(message);
        }
    }

    let run_error = error.or(worktree_error);
    let _ = channel.send(ChatStreamEvent::AgentDone {
        aborted,
        error: run_error.clone(),
    });
    // Lifecycle mirror of AgentDone (v0.1.1): a user stop stays silent, a
    // run or worktree merge-back failure reports `error`, a clean run
    // reports `finished`.
    if !aborted {
        match &run_error {
            Some(message) => emit_lifecycle(&state, conversation_id, "error", Some(message.clone())),
            None => emit_lifecycle(&state, conversation_id, "finished", None),
        }
    }
    if let Some(message) = run_error {
        return Err(message);
    }
    Ok(generation_id)
}

/// The CLI prompt: everything said before, then the new message — so a brain
/// switched from another mode (or mid-thread) keeps the full story.
fn transcript_prompt(history: &[Message], content: &str) -> String {
    const MAX_PRIOR: usize = 40;
    let prior: Vec<&Message> = history[..history.len().saturating_sub(1)]
        .iter()
        .filter(|message| message.role == "user" || message.role == "assistant")
        .collect();
    if prior.is_empty() {
        return content.to_string();
    }
    let mut prompt = String::from("Earlier in this conversation, for context:\n\n");
    for message in prior.iter().rev().take(MAX_PRIOR).rev() {
        let label = if message.role == "user" { "User" } else { "Assistant" };
        prompt.push_str(&format!("{label}: {}\n\n", message.content));
    }
    prompt.push_str("The user's new message:\n");
    prompt.push_str(content);
    prompt
}

// ---- Brainstorm phase lifecycle (v0.1.3, issue #71) --------------------------

/// A phase marker scanned out of a completed assistant message: a phase the
/// pipeline advanced to, or `Done` — the pipeline has finished and the
/// stored phase clears.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum BrainstormMarker {
    Phase(&'static str),
    Done,
}

/// Extracts the newest valid `klepai:brainstorm phase="…"` marker from an
/// assistant message's text (v0.1.3, issue #71). Tolerant like the repo's
/// other text parses — quoted and unquoted values both count, unknown or
/// malformed markers are ignored — and the newest valid marker in one
/// message wins. `None` when no valid marker is present: a side question
/// (or any marker-free reply) changes nothing.
pub fn scan_brainstorm_marker(text: &str) -> Option<BrainstormMarker> {
    const NEEDLE: &str = "klepai:brainstorm";
    let mut latest = None;
    let mut rest = text;
    while let Some(start) = rest.find(NEEDLE) {
        rest = &rest[start + NEEDLE.len()..];
        if let Some(phase) = parse_phase_attribute(rest) {
            latest = Some(if phase == "done" {
                BrainstormMarker::Done
            } else {
                BrainstormMarker::Phase(phase)
            });
        }
    }
    latest
}

/// Parses the `phase=…` attribute that may follow a `klepai:brainstorm`
/// occurrence: optional whitespace, single or double quotes (or none), and
/// only a value from the six phases or `done` counts.
fn parse_phase_attribute(rest: &str) -> Option<&'static str> {
    const VALUES: [&str; 7] = [
        "ask",
        "blueprint",
        "carve",
        "dispatch",
        "tdd",
        "ship",
        "done",
    ];
    let rest = rest.trim_start().strip_prefix("phase")?;
    let rest = rest.trim_start().strip_prefix('=')?;
    let rest = rest.trim_start();
    let value = if let Some(quoted) = rest.strip_prefix(['"', '\'']) {
        let end = quoted.find(['"', '\''])?;
        &quoted[..end]
    } else {
        let end = rest
            .find(|c: char| !(c.is_ascii_alphanumeric() || c == '_'))
            .unwrap_or(rest.len());
        &rest[..end]
    };
    VALUES.iter().find(|valid| **valid == value).copied()
}

/// Persists the phase a completed Brainstorm message advanced to (v0.1.3,
/// issue #71). The caller only invokes this for `brainstorm` conversations
/// — a marker string pasted anywhere else is inert text. Best-effort: the
/// send itself already succeeded, so a persistence failure is logged, never
/// surfaced as a send error.
fn apply_brainstorm_marker(state: &AppState, conversation_id: i64, final_text: &str) {
    let Some(marker) = scan_brainstorm_marker(final_text) else {
        return;
    };
    let phase = match marker {
        BrainstormMarker::Phase(phase) => Some(phase),
        BrainstormMarker::Done => None,
    };
    let guard = match state.store.lock() {
        Ok(guard) => guard,
        Err(_) => return,
    };
    if let Err(error) = guard.set_brainstorm_phase(conversation_id, phase) {
        crate::agent::agent_log(&format!(
            "brainstorm phase persist failed conversation={conversation_id}: {error}"
        ));
        return;
    }
    if let Err(error) = guard.touch_conversation(conversation_id) {
        crate::agent::agent_log(&format!(
            "brainstorm phase touch failed conversation={conversation_id}: {error}"
        ));
    }
}

/// Where a server-brain loop runs. The scope decides the advertised set and
/// what a non-MCP call does — the gate chain is identical for every mode.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum ToolScope {
    /// Agent/Brainstorm sends (and the Unrestricted switch on top): the
    /// built-in project tools ride along and execute on this machine, the
    /// MCP tools merge into the list.
    Agent,
    /// Natural sends with connected MCP servers (v0.1.4): the MCP tools
    /// alone are advertised — nothing executes on this machine.
    Natural,
}

/// Agent mode with a server-model brain: a bounded tool loop. Each turn the
/// model either answers (text → assistant message) or calls tools, which
/// Klepai executes locally inside the project folder and feeds back. With
/// the Unrestricted switch on (issue #61; a per-conversation flag since the
/// v0.1.3 PO fix) the permission gate is gone entirely: every tool class
/// executes without consulting standing rules and without ever surfacing an
/// ask — so no `needs_input` can fire from permissions there.
async fn run_tool_loop(
    state: &State<'_, AppState>,
    conversation_id: i64,
    unrestricted: bool,
    cwd: &Path,
    content: &str,
    images: &[String],
    skill_id: Option<i64>,
    abort: &AbortFlag,
    channel: &Channel<ChatStreamEvent>,
) -> Result<Vec<Segment>, String> {
    server_brain_loop(
        state,
        conversation_id,
        unrestricted,
        ToolScope::Agent,
        cwd,
        content,
        images,
        skill_id,
        abort,
        channel,
    )
    .await
}

/// The shared server-brain loop (v0.1.4): one bounded tool loop serving both
/// scopes — Agent/Brainstorm sends via [`run_tool_loop`], and Natural sends
/// once MCP servers are connected (issue #79). The loop is mode-agnostic:
/// `read_skill` stays the only gateless tool, the Unrestricted switch
/// auto-runs before any rule read, a Standing Allowed rule matching the full
/// `server__tool` name auto-runs, and everything else swaps the composer to
/// Allow/Deny.
async fn server_brain_loop(
    state: &State<'_, AppState>,
    conversation_id: i64,
    unrestricted: bool,
    scope: ToolScope,
    cwd: &Path,
    content: &str,
    images: &[String],
    skill_id: Option<i64>,
    abort: &AbortFlag,
    channel: &Channel<ChatStreamEvent>,
) -> Result<Vec<Segment>, String> {
    const MAX_ITERATIONS: usize = 12;

    let (endpoint, model, options) = {
        let guard = state.store.lock().map_err(|e| e.to_string())?;
        let (endpoint, model, mut options) =
            resolve_target(&guard, conversation_id).map_err(|e| e.to_string())?;
        let brainstorm =
            guard.get_conversation(conversation_id).map_err(|e| e.to_string())?.mode == "brainstorm";
        apply_skill_injection(&guard, &state.skills, &mut options, skill_id, brainstorm)
            .map_err(|e| e.to_string())?;
        (endpoint, model, options)
    };

    let mut messages: Vec<Value> = Vec::new();
    if let Some(system) = options
        .system_prompt
        .as_deref()
        .filter(|prompt| !prompt.trim().is_empty())
    {
        messages.push(json!({ "role": "system", "content": system }));
    }
    // Prior turns ride along as plain text context (tool blocks excluded —
    // their results are already summarized in the assistant replies).
    {
        let guard = state.store.lock().map_err(|e| e.to_string())?;
        for message in guard
            .list_messages(conversation_id)
            .map_err(|e| e.to_string())?
        {
            if matches!(message.role.as_str(), "user" | "assistant") {
                messages.push(json!({ "role": message.role, "content": message.content }));
            }
        }
    }
    // The last entry is the message being sent — drop the duplicate.
    messages.pop();
    let mut user_message = json!({ "role": "user", "content": content });
    if !images.is_empty() {
        match endpoint.kind {
            crate::store::ServerKind::Ollama => {
                user_message["images"] = json!(images
                    .iter()
                    .map(|image| crate::gateway::bare_base64(image))
                    .collect::<Vec<_>>());
            }
            crate::store::ServerKind::OpenAiCompatible => {
                let mut parts = vec![json!({ "type": "text", "text": content })];
                for image in images {
                    parts.push(json!({ "type": "image_url", "image_url": { "url": image } }));
                }
                user_message["content"] = Value::Array(parts);
            }
        }
    }
    messages.push(user_message);

    // The advertised list (issue #79). Agent keeps the built-in specs
    // untouched — the MCP schemas only merge in when at least one server is
    // connected, so a zero-server payload stays byte-identical. A Natural
    // send advertises the MCP tools alone.
    let mut tools = crate::tools::tool_specs();
    let mcp_tools = state.mcp.tool_specs().await;
    match scope {
        ToolScope::Agent if mcp_tools.as_array().is_some_and(|list| !list.is_empty()) => {
            if let (Some(list), Some(merged)) = (tools.as_array_mut(), mcp_tools.as_array()) {
                list.extend(merged.iter().cloned());
            }
        }
        ToolScope::Agent => {}
        ToolScope::Natural => tools = mcp_tools,
    }
    let mut segments: Vec<Segment> = Vec::new();

    for _ in 0..MAX_ITERATIONS {
        if abort.is_aborted() {
            break;
        }
        let outcome = state
            .gateway
            .complete(
                &endpoint,
                &model,
                messages.clone(),
                Some(&tools),
                &options,
                abort,
            )
            .await
            .map_err(|error| error.to_string())?;

        if !outcome.thinking.is_empty() {
            emit_activity(channel, &mut segments, "Thinking", &outcome.thinking);
        }
        if !outcome.content.is_empty() {
            segments.push(Segment::Text(outcome.content.clone()));
        }
        if outcome.tool_calls.is_empty() {
            break;
        }

        // Mirror the assistant turn (text + calls) for the next request.
        let calls_json: Vec<Value> = outcome
            .tool_calls
            .iter()
            .map(|call| {
                json!({
                    "id": call.id,
                    "type": "function",
                    "function": {
                        "name": call.name,
                        "arguments": serde_json::to_string(&call.arguments)
                            .unwrap_or_else(|_| "{}".into()),
                    },
                })
            })
            .collect();
        let mut assistant = json!({ "role": "assistant", "content": outcome.content });
        assistant["tool_calls"] = Value::Array(calls_json);
        messages.push(assistant);

        for call in outcome.tool_calls {
            if abort.is_aborted() {
                break;
            }
            let (running, done, head) = tool_block_titles(&call);
            let _ = channel.send(ChatStreamEvent::ActivityStart { title: running });
            // Permission gate (issue #28): commands and file writes ask the
            // user first unless a standing rule already covers them.
            let arguments_json =
                serde_json::to_string(&call.arguments).unwrap_or_else(|_| "{}".into());
            let target = permission_target(&call.name, &arguments_json);
            // read_skill is how a server brain pulls a skill's full text
            // (issue #34): a library read, not a project action — it never
            // asks for permission, and disabled/unknown names are refused
            // by the SkillStore itself.
            let result = if call.name == "read_skill" {
                match call
                    .arguments
                    .get("skill")
                    .and_then(Value::as_str)
                    .map(str::to_string)
                    .filter(|name| !name.trim().is_empty())
                {
                    Some(name) => {
                        let guard = state.store.lock().map_err(|_| "store lock poisoned")?;
                        match state.skills.skill_prompt_by_name(&guard, &name) {
                            Ok(prompt) => prompt.content,
                            Err(error) => format!("error: {error}"),
                        }
                    }
                    None => "error: read_skill needs a skill name from the skills list".into(),
                }
            } else if let Some((server_id, tool)) = state.mcp.resolve(&call.name).await {
                // An MCP tool (v0.1.4) rides the same gate chain as every
                // other tool: the Unrestricted switch answers yes before any
                // rule is read, a Standing Allowed rule matching the full
                // `server__tool` name auto-runs ("Always allow" stores
                // exactly that), anything else swaps the composer to
                // Allow/Deny — denial returns the standard string.
                let allowed = unrestricted || {
                    let rules = {
                        let guard = state.store.lock().map_err(|_| "store lock poisoned")?;
                        guard
                            .rules_for_conversation(conversation_id)
                            .map_err(|e| e.to_string())?
                    };
                    if auto_allowed(&rules, &call.name, &target) {
                        true
                    } else {
                        ask_permission(state, channel, conversation_id, &call.name, &target, abort)
                            .await
                    }
                };
                if allowed {
                    state.mcp.call_tool(server_id, &tool, &call.arguments).await
                } else {
                    format!(
                        "error: the user denied running `{target}` — do not retry it without asking."
                    )
                }
            } else if unrestricted {
                // Unrestricted mode (issue #61): no exception list, every
                // tool class runs — the gate answers yes before standing
                // rules are even read.
                match scope {
                    ToolScope::Agent => crate::tools::execute(cwd, &call).await,
                    ToolScope::Natural => format!("error: unknown tool {}", call.name),
                }
            } else {
                let allowed = {
                    let rules = {
                        let guard = state.store.lock().map_err(|_| "store lock poisoned")?;
                        guard
                            .rules_for_conversation(conversation_id)
                            .map_err(|e| e.to_string())?
                    };
                    if auto_allowed(&rules, &call.name, &target) {
                        true
                    } else {
                        ask_permission(state, channel, conversation_id, &call.name, &target, abort)
                            .await
                    }
                };
                if allowed {
                    match scope {
                        ToolScope::Agent => crate::tools::execute(cwd, &call).await,
                        ToolScope::Natural => format!("error: unknown tool {}", call.name),
                    }
                } else {
                    format!(
                        "error: the user denied running `{target}` — do not retry it without asking."
                    )
                }
            };
            let detail = format!("{head}\n\n→ {}", crate::tools::cap_for_detail(&result));
            let _ = channel.send(ChatStreamEvent::ActivityAppend { detail: detail.clone() });
            let _ = channel.send(ChatStreamEvent::ActivityRetitle { title: done.clone() });
            let _ = channel.send(ChatStreamEvent::ActivityEnd);
            segments.push(Segment::Activity {
                title: done.clone(),
                detail,
            });
            // Feed the result back — the tool role is spelled the same for
            // both dialects except for OpenAI's tool_call_id.
            let mut tool_message = json!({ "role": "tool", "content": result });
            if endpoint.kind == crate::store::ServerKind::OpenAiCompatible {
                tool_message["tool_call_id"] = json!(call.id);
            }
            messages.push(tool_message);
        }
    }
    Ok(segments)
}

/// Persists one completed loop's segments in order — text → assistant
/// messages, activity blocks → `tool` messages with a JSON payload the UI
/// unpacks into collapsible blocks — then returns the refreshed history for
/// the push. Shared by the agent pipeline and the natural MCP loop.
fn persist_loop_segments(
    state: &State<'_, AppState>,
    conversation_id: i64,
    segments: &[Segment],
) -> Result<Vec<Message>, String> {
    let guard = state.store.lock().map_err(|_| "store lock poisoned")?;
    for segment in segments {
        match segment {
            Segment::Text(text) => {
                guard
                    .insert_message_full(conversation_id, "assistant", text, None, &[], None)
                    .map_err(|e| e.to_string())?;
            }
            Segment::Activity { title, detail } => {
                let payload = serde_json::json!({ "title": title, "detail": detail }).to_string();
                guard
                    .insert_message_full(conversation_id, "tool", &payload, None, &[], None)
                    .map_err(|e| e.to_string())?;
            }
        }
    }
    guard
        .touch_conversation(conversation_id)
        .map_err(|e| e.to_string())?;
    guard
        .list_messages(conversation_id)
        .map_err(|e| e.to_string())
}

/// Surfaces one permission ask to the UI and waits for the decision
/// (server-brain tool loop path, issue #28). Stop ends the wait as a denial;
/// the pending entry is always cleaned up.
async fn ask_permission(
    state: &State<'_, AppState>,
    channel: &Channel<ChatStreamEvent>,
    conversation_id: i64,
    tool_name: &str,
    target: &str,
    abort: &AbortFlag,
) -> bool {
    let request_id = format!(
        "loop-{}",
        state.next_generation.fetch_add(1, Ordering::SeqCst)
    );
    let (responder, mut receiver) = oneshot::channel();
    state
        .permissions
        .lock()
        .expect("permission lock")
        .insert(
            request_id.clone(),
            PendingPermission::Loop {
                responder,
                tool_name: tool_name.to_string(),
                target: target.to_string(),
                conversation_id,
            },
        );
    // The conversation now waits on the user — background listeners learn
    // it here (v0.1.1).
    emit_lifecycle(state, conversation_id, "needs_input", None);
    let _ = channel.send(ChatStreamEvent::PermissionRequest {
        request_id: request_id.clone(),
        tool_name: tool_name.to_string(),
        target: target.to_string(),
        input_json: String::new(),
    });

    let mut allowed = false;
    loop {
        if abort.is_aborted() {
            break;
        }
        match receiver.try_recv() {
            Ok(answer) => {
                allowed = answer;
                break;
            }
            Err(oneshot::error::TryRecvError::Empty) => {
                tokio::time::sleep(Duration::from_millis(100)).await;
            }
            Err(oneshot::error::TryRecvError::Closed) => break,
        }
    }
    // `respond_permission` removed the entry on an answer (and emitted
    // `needs_input_cleared` itself); an aborted or abandoned ask leaves it
    // behind — drop it either way, and clear the surface only when this
    // removal is the one that actually took the entry.
    let removed = state
        .permissions
        .lock()
        .expect("permission lock")
        .remove(&request_id)
        .is_some();
    if removed {
        emit_lifecycle(state, conversation_id, "needs_input_cleared", None);
    }
    allowed
}

/// Emits a reasoning/activity block the same way the CLI path does.
fn emit_activity(
    channel: &Channel<ChatStreamEvent>,
    segments: &mut Vec<Segment>,
    title: &str,
    detail: &str,
) {
    let _ = channel.send(ChatStreamEvent::ActivityStart {
        title: title.to_string(),
    });
    let _ = channel.send(ChatStreamEvent::ActivityAppend {
        detail: detail.to_string(),
    });
    let _ = channel.send(ChatStreamEvent::ActivityEnd);
    segments.push(Segment::Activity {
        title: title.to_string(),
        detail: detail.to_string(),
    });
}

/// (running title, done title, detail head) for one local tool call.
fn tool_block_titles(call: &crate::gateway::ToolCall) -> (String, String, String) {
    let arguments = serde_json::to_string(&call.arguments).unwrap_or_else(|_| "{}".into());
    let string_arg = |key: &str| {
        call.arguments
            .get(key)
            .and_then(Value::as_str)
            .unwrap_or_default()
            .to_string()
    };
    match call.name.as_str() {
        "run_command" => {
            let command = string_arg("command");
            (
                format!("Running $ {command}"),
                format!("Ran $ {command}"),
                arguments,
            )
        }
        "read_file" => {
            let path = string_arg("path");
            (
                format!("Reading {path}"),
                format!("Read {path}"),
                arguments,
            )
        }
        "write_file" => {
            let path = string_arg("path");
            (
                format!("Writing {path}"),
                format!("Wrote {path}"),
                arguments,
            )
        }
        "list_files" => {
            let path = string_arg("path");
            let target = if path.is_empty() { "project".to_string() } else { path };
            (
                format!("Listing {target}"),
                format!("Listed {target}"),
                arguments,
            )
        }
        other => (
            format!("Calling {other}"),
            format!("Called {other}"),
            arguments,
        ),
    }
}
/// Regenerates the reply. When the history ends with an assistant message
/// that answer becomes the anchor's first variant (issue #43) — kept, not
/// deleted — and the fresh answer joins it as the next variant once it
/// lands. When the history ends with a user message (a send that failed
/// before any reply arrived) there is nothing to keep and the reply is
/// simply attempted again — which is also what the UI's Retry button does.
#[tauri::command]
pub async fn regenerate(
    state: State<'_, AppState>,
    conversation_id: i64,
    channel: Channel<ChatStreamEvent>,
) -> CmdResult<u64> {
    let anchor = {
        let guard = state.store.lock().map_err(|_| "store lock poisoned")?;
        let anchor = match guard.last_message(conversation_id).map_err(|e| e.to_string())? {
            Some(last) if last.role == "assistant" => Some(last),
            _ => None,
        };
        guard.touch_conversation(conversation_id).map_err(|e| e.to_string())?;
        anchor
    };
    stream_reply(&state, conversation_id, None, anchor.as_ref(), &channel).await
}

/// Variants of the conversation's last assistant answer (issue #43) — the
/// ring the bubble navigates. Empty until the first regenerate click or a
/// mid-run stop (issue #45) gives the answer a second kept attempt.
#[tauri::command]
pub fn list_variants(
    state: State<'_, AppState>,
    conversation_id: i64,
) -> CmdResult<Vec<crate::store::MessageVariant>> {
    with_store(&state, |store| store.list_variants(conversation_id))
}

/// Shows one variant of the last answer (issue #43): flips the visible
/// marker and mirrors its content into the anchor row, so the next send's
/// flat history carries exactly what the user is looking at.
#[tauri::command]
pub fn show_variant(state: State<'_, AppState>, variant_id: i64) -> CmdResult<()> {
    with_store(&state, |store| store.show_variant(variant_id))
}

/// Edits one of the user's own messages: rewrites its content, drops every
/// later message in the path, and streams a fresh reply from that point.
/// The original message's image attachments are kept.
#[tauri::command]
pub async fn edit_message(
    state: State<'_, AppState>,
    conversation_id: i64,
    message_id: i64,
    content: String,
    channel: Channel<ChatStreamEvent>,
) -> CmdResult<u64> {
    let content = content.trim().to_string();
    if content.is_empty() {
        return Err("edited message must not be empty".into());
    }
    {
        let guard = state.store.lock().map_err(|_| "store lock poisoned")?;
        let message = guard.get_message(message_id).map_err(|e| e.to_string())?;
        if message.conversation_id != conversation_id {
            return Err("message does not belong to this conversation".into());
        }
        if message.role != "user" {
            return Err("only your own messages can be edited".into());
        }
        guard
            .update_message_content(message_id, &content)
            .map_err(|e| e.to_string())?;
        guard
            .truncate_after(conversation_id, message_id)
            .map_err(|e| e.to_string())?;
        guard.touch_conversation(conversation_id).map_err(|e| e.to_string())?;
        let messages = guard.list_messages(conversation_id).map_err(|e| e.to_string())?;
        let _ = channel.send(ChatStreamEvent::History { messages });
    }
    stream_reply(&state, conversation_id, None, None, &channel).await
}

/// Persists the per-conversation chat settings. An empty system prompt means
/// "no prompt"; empty number fields arrive as `None` and clear the value.
#[tauri::command]
pub fn set_conversation_settings(
    state: State<'_, AppState>,
    id: i64,
    system_prompt: Option<String>,
    temperature: Option<f64>,
    context_len: Option<i64>,
) -> CmdResult<()> {
    with_store(&state, |store| {
        let prompt = system_prompt
            .as_deref()
            .map(str::trim)
            .filter(|s| !s.is_empty());
        store.set_conversation_settings(id, prompt, temperature, context_len)
    })
}

// ---- Message actions ---------------------------------------------------------

#[tauri::command]
pub fn delete_message(state: State<'_, AppState>, message_id: i64) -> CmdResult<()> {
    with_store(&state, |store| store.delete_message(message_id))
}

/// Copies the selected message and everything after it into a new
/// conversation. The UI only triggers it — the semantics live in the Store.
#[tauri::command]
pub fn fork_conversation(
    state: State<'_, AppState>,
    conversation_id: i64,
    message_id: i64,
) -> CmdResult<Conversation> {
    with_store(&state, |store| {
        store.fork_conversation(conversation_id, message_id)
    })
}

// ---- Search ------------------------------------------------------------------

/// Full-text search across all conversations. Hits carry the conversation
/// context so the UI can jump straight to the message.
#[tauri::command]
pub fn search_messages(
    state: State<'_, AppState>,
    query: String,
    limit: Option<usize>,
) -> CmdResult<Vec<crate::store::SearchHit>> {
    with_store(&state, |store| store.search(&query, limit.unwrap_or(50)))
}

/// Aborts a running generation. The send pipeline notices within ~150 ms and
/// persists the partial reply.
#[tauri::command]
pub fn stop_generation(state: State<'_, AppState>, generation_id: u64) -> CmdResult<()> {
    let generations = state
        .generations
        .lock()
        .map_err(|_| "generation lock poisoned")?;
    if let Some(abort) = generations.get(&generation_id) {
        abort.abort();
    }
    Ok(())
}

// ---- Agent composer helpers --------------------------------------------------

/// Build directories that never belong in an '@' mention list.
const SKIP_PROJECT_DIRS: [&str; 11] = [
    ".git",
    "node_modules",
    "target",
    "dist",
    "build",
    ".next",
    "__pycache__",
    ".venv",
    "venv",
    ".idea",
    ".vscode",
];

/// Relative paths inside the conversation's project folder, for the '@'
/// mention palette. Shallow walk (depth 4), noise dirs skipped, `limit` cap.
#[tauri::command]
pub fn list_project_files(
    state: State<'_, AppState>,
    conversation_id: i64,
    query: String,
    limit: Option<usize>,
) -> CmdResult<Vec<String>> {
    let project_path = {
        let guard = state.store.lock().map_err(|_| "store lock poisoned")?;
        guard
            .get_conversation(conversation_id)
            .map_err(|e| e.to_string())?
            .project_path
            .ok_or("no project folder selected — pick one in the mode selector")?
    };
    let root = expand_home(&project_path);
    if !root.is_dir() {
        return Err(format!("Project folder does not exist: {project_path}"));
    }
    let query_lc = query.to_lowercase();
    let mut files = Vec::new();
    collect_project_files(
        &root,
        &root,
        &query_lc,
        limit.unwrap_or(30),
        0,
        &mut files,
    );
    Ok(files)
}

fn collect_project_files(
    dir: &Path,
    root: &Path,
    query: &str,
    limit: usize,
    depth: u8,
    out: &mut Vec<String>,
) {
    if out.len() >= limit || depth > 4 {
        return;
    }
    let Ok(entries) = std::fs::read_dir(dir) else {
        return;
    };
    let mut entries: Vec<std::fs::DirEntry> = entries.flatten().collect();
    entries.sort_by_key(|entry| entry.file_name());
    for entry in entries {
        if out.len() >= limit {
            return;
        }
        let path = entry.path();
        let name = entry.file_name();
        let name = name.to_string_lossy();
        if path.is_dir() {
            if SKIP_PROJECT_DIRS.contains(&name.as_ref()) || name.starts_with('.') {
                continue;
            }
            collect_project_files(&path, root, query, limit, depth + 1, out);
        } else {
            let relative = path
                .strip_prefix(root)
                .unwrap_or(&path)
                .to_string_lossy()
                .into_owned();
            if !query.is_empty() && !relative.to_lowercase().contains(query) {
                continue;
            }
            out.push(relative);
        }
    }
}

// ---- Agent collisions & worktrees (issues #38–#41) --------------------------

/// The agent send's working folder — the collision chokepoint. Natural mode
/// (read-only) never touches the registry: it runs in the home directory and
/// cannot collide with anyone. Agent mode resolves the conversation's
/// worktree override first (a worktree run is isolated by construction and
/// never collides with a raw run on the project), then asks the registry,
/// then applies the dialog's decision; no decision under collision is a
/// refusal naming the blocker.
///
/// `home` is injectable so tests seed a fake home (precedent:
/// `cli_models_in_home`); `blocker_title` names the blocking conversation.
pub async fn resolve_send_cwd(
    home: Option<PathBuf>,
    access: crate::agent::AgentAccess,
    project_path: Option<&str>,
    conversation_id: i64,
    runs: &RunRegistry,
    worktrees: &tokio::sync::Mutex<WorktreeOverrides>,
    blocker_title: &(dyn Fn(i64) -> Option<String> + Send + Sync),
    collision_choice: Option<&str>,
) -> Result<(PathBuf, bool), String> {
    if !access.grants_writes() {
        return Ok((home.unwrap_or_else(|| PathBuf::from(".")), false));
    }
    // 1. A live worktree override wins — the run is isolated by
    //    construction and never collides with a raw run on the project.
    let override_path = worktrees.lock().await.get(&conversation_id).cloned();
    if let Some(worktree) = override_path {
        if worktree.is_dir() {
            return Ok((worktree, true));
        }
        // The copy vanished (manual cleanup) — drop the stale override.
        worktrees.lock().await.remove(&conversation_id);
    }
    let raw_path = project_path
        .ok_or("no project folder selected — pick one in the mode selector")?;
    let expanded = expand_home_in(raw_path, home.as_deref());
    if !expanded.is_dir() {
        return Err(format!("Project folder does not exist: {raw_path}"));
    }
    let cwd = expanded
        .canonicalize()
        .map_err(|error| format!("cannot resolve project folder: {error}"))?;
    // 2. Registry check — the dialog asked ahead of this send and the
    //    decision rides along. A collision without a decision refuses.
    if let Some((blocker_id, blocker_path)) =
        collision::find_collision(runs, conversation_id, &cwd)
    {
        let named = blocker_title(blocker_id)
            .map(|title| format!("“{title}” (conversation #{blocker_id})"))
            .unwrap_or_else(|| format!("conversation #{blocker_id}"));
        return match collision_choice {
            Some("proceed") => Ok((cwd, false)),
            Some("worktree") => {
                let worktree = collision::worktree_dir_for(&cwd, conversation_id)?;
                let branch = collision::branch_for(conversation_id);
                collision::create_worktree(&cwd, &worktree, &branch).await?;
                let resolved = worktree
                    .canonicalize()
                    .map_err(|error| format!("cannot resolve worktree folder: {error}"))?;
                worktrees
                    .lock()
                    .await
                    .insert(conversation_id, resolved.clone());
                Ok((resolved, true))
            }
            _ => Err(format!(
                "collision: {named} is already working in {} — choose “Run anyway” or “Run in worktree” for this folder",
                blocker_path.display()
            )),
        };
    }
    Ok((cwd, false))
}

/// Closes a worktree run (issues #40/#41): auto-commits the branch (owner
/// requirement — commits happen in the copy, the main history is never
/// touched) and tells the UI whether anything landed. Zero changes → no
/// commit, informational event only, and the worktree + branch are removed
/// (nothing of value stays behind).
async fn finish_worktree_run(
    state: &State<'_, AppState>,
    conversation_id: i64,
    main: &Path,
    worktree: &Path,
    channel: &Channel<ChatStreamEvent>,
) -> Result<(), String> {
    let branch = collision::branch_for(conversation_id);
    let title = {
        let guard = state.store.lock().map_err(|_| "store lock poisoned")?;
        guard
            .get_conversation(conversation_id)
            .map(|conversation| conversation.title.clone())
            .unwrap_or_else(|_| format!("conversation #{conversation_id}"))
    };
    let message =
        format!("Klepai agent — conversation “{title}” (#{conversation_id})");
    let summary = match collision::commit_worktree(worktree, &message).await? {
        Some(summary) => summary,
        None => {
            // Zero changes: nothing to merge — close the loop.
            collision::remove_worktree(main, worktree).await?;
            collision::delete_branch(main, &branch).await?;
            state.worktrees.lock().await.remove(&conversation_id);
            let _ = channel.send(ChatStreamEvent::WorktreeFinished {
                status: "clean".into(),
                branch: branch.clone(),
                path: worktree.display().to_string(),
                summary: "The agent made no changes in the worktree — nothing to merge."
                    .into(),
            });
            return Ok(());
        }
    };
    let _ = channel.send(ChatStreamEvent::WorktreeFinished {
        status: "changes".into(),
        branch: branch.clone(),
        path: worktree.display().to_string(),
        summary,
    });
    Ok(())
}

/// The frontend's pre-send ask: is another agent working in this
/// conversation's folder? Natural-mode conversations never participate, so
/// they always answer "nobody". `has_git` decides whether the worktree
/// choice is offered.
#[derive(Debug, Serialize)]
pub struct WorktreeResolution {
    pub status: String, // "merged" | "kept" | "conflict"
    pub branch: String,
    pub summary: String,
    /// Manual commands when the merge is left to the user (conflict, keep).
    pub commands: Vec<String>,
}

#[tauri::command]
pub async fn check_agent_collision(
    state: State<'_, AppState>,
    conversation_id: i64,
) -> CmdResult<CollisionCheck> {
    let runs_snapshot = state
        .runs
        .lock()
        .map_err(|_| "runs lock poisoned")?
        .clone();
    let (mode, project_path) = {
        let guard = state.store.lock().map_err(|_| "store lock poisoned")?;
        let conversation = guard
            .get_conversation(conversation_id)
            .map_err(|e| e.to_string())?;
        (conversation.mode.clone(), conversation.project_path.clone())
    };
    // Brainstorm (v0.1.3) joins Agent: it runs an agent in the project
    // folder, so it participates in the collision check too.
    if mode != "agent" && mode != "brainstorm" {
        return Ok(CollisionCheck {
            blocker: None,
            has_git: false,
        });
    }
    let Some(raw_path) = project_path else {
        return Ok(CollisionCheck {
            blocker: None,
            has_git: false,
        });
    };
    let expanded = expand_home(&raw_path);
    if !expanded.is_dir() {
        return Ok(CollisionCheck {
            blocker: None,
            has_git: false,
        });
    }
    let cwd = expanded
        .canonicalize()
        .map_err(|e| format!("cannot resolve project folder: {e}"))?;
    let blocker = collision::find_collision(&runs_snapshot, conversation_id, &cwd)
        .map(|(blocker_id, blocker_path)| {
            let title = state
                .store
                .lock()
                .ok()
                .and_then(|guard| guard.get_conversation(blocker_id).ok())
                .map(|conversation| conversation.title)
                .unwrap_or_else(|| format!("conversation #{blocker_id}"));
            CollisionBlocker {
                conversation_id: blocker_id,
                title,
                path: blocker_path.display().to_string(),
            }
        });
    let has_git = collision::is_git_work_tree(&cwd).await;
    Ok(CollisionCheck { blocker, has_git })
}

/// The user's merge-back decision (issues #40/#41) after a worktree run
/// ended with changes on its branch. `merge = true` merges into the main
/// checkout — on conflict the merge aborts (main untouched, branch and
/// worktree kept) and the answer carries the exact manual commands. The
/// outcome is also recorded in the thread as an activity block.
#[tauri::command]
pub async fn resolve_worktree(
    state: State<'_, AppState>,
    conversation_id: i64,
    merge: bool,
) -> CmdResult<WorktreeResolution> {
    let main = {
        let guard = state.store.lock().map_err(|_| "store lock poisoned")?;
        let conversation = guard
            .get_conversation(conversation_id)
            .map_err(|e| e.to_string())?;
        let raw_path = conversation
            .project_path
            .as_deref()
            .ok_or("this conversation has no project folder")?;
        expand_home(raw_path)
            .canonicalize()
            .map_err(|e| format!("cannot resolve project folder: {e}"))?
    };
    let branch = collision::branch_for(conversation_id);
    let worktree = {
        let overridden = state.worktrees.lock().await.get(&conversation_id).cloned();
        match overridden {
            Some(path) if path.is_dir() => path,
            _ => collision::worktree_dir_for(&main, conversation_id)?,
        }
    };
    if !worktree.is_dir() {
        return Err(format!("worktree folder is gone: {}", worktree.display()));
    }
    let resolution = if merge {
        match collision::merge_branch(&main, &branch).await? {
            collision::MergeOutcome::Merged { summary } => {
                // Worktree first: git refuses to delete a branch still
                // checked out in a worktree.
                collision::remove_worktree(&main, &worktree).await?;
                collision::delete_branch(&main, &branch).await?;
                state.worktrees.lock().await.remove(&conversation_id);
                WorktreeResolution {
                    status: "merged".into(),
                    branch: branch.clone(),
                    summary,
                    commands: Vec::new(),
                }
            }
            collision::MergeOutcome::Conflicted { output } => {
                // The main checkout is already restored (merge aborted) —
                // both the branch and the worktree stay for a manual merge.
                WorktreeResolution {
                    status: "conflict".into(),
                    branch: branch.clone(),
                    summary: output,
                    commands: vec![
                        format!("git -C \"{}\" merge {branch}", main.display()),
                        format!(
                            "git -C \"{}\" worktree remove \"{}\"",
                            main.display(),
                            worktree.display()
                        ),
                        format!("git -C \"{}\" branch -D {branch}", main.display()),
                    ],
                }
            }
        }
    } else {
        collision::remove_worktree(&main, &worktree).await?;
        state.worktrees.lock().await.remove(&conversation_id);
        WorktreeResolution {
            status: "kept".into(),
            branch: branch.clone(),
            summary: format!(
                "branch {branch} kept for a manual merge — the worktree folder was removed"
            ),
            commands: vec![format!("git -C \"{}\" merge {branch}", main.display())],
        }
    };
    // Record the outcome in the thread so it survives — a tool-role payload
    // renders as an activity block, the same as agent activity.
    {
        let guard = state.store.lock().map_err(|_| "store lock poisoned")?;
        let (head, detail) = match resolution.status.as_str() {
            "merged" => (format!("Merged {branch}"), resolution.summary.clone()),
            "kept" => (
                format!("Kept {branch}"),
                format!(
                    "{}\n\n{}",
                    resolution.summary,
                    resolution.commands.join("\n")
                ),
            ),
            _ => (
                format!("Merge conflict — {branch} kept"),
                format!(
                    "The merge hit conflicts and was aborted — the main folder is untouched. Merge by hand:\n\n{}\n\n{}",
                    resolution.commands.first().map(String::as_str).unwrap_or_default(),
                    resolution.summary
                ),
            ),
        };
        let payload = serde_json::json!({ "title": head, "detail": detail }).to_string();
        guard
            .insert_message_full(conversation_id, "tool", &payload, None, &[], None)
            .map_err(|e| e.to_string())?;
    }
    Ok(resolution)
}

// ---- Terminal (issue #84) ----------------------------------------------------

/// Thin adapters over the terminal hub — the hub holds all behavior (and the
/// tests); these only map the UI's four intents onto it. The hub's event sink
/// is wired to the global emitter once, at setup (lib.rs).
#[tauri::command]
pub fn terminal_spawn(state: State<'_, AppState>, cols: u16, rows: u16) -> CmdResult<u64> {
    state.terminal.spawn(cols, rows)
}

#[tauri::command]
pub fn terminal_write(state: State<'_, AppState>, id: u64, data: String) -> CmdResult<()> {
    state.terminal.write(id, &data)
}

#[tauri::command]
pub fn terminal_resize(state: State<'_, AppState>, id: u64, cols: u16, rows: u16) -> CmdResult<()> {
    state.terminal.resize(id, cols, rows)
}

#[tauri::command]
pub fn terminal_kill(state: State<'_, AppState>, id: u64) -> CmdResult<()> {
    state.terminal.kill(id)
}

#[cfg(test)]
mod skill_injection_tests {
    use super::apply_skill_injection;
    use crate::gateway::ChatOptions;
    use crate::skills::test_support::Scratch;

    fn options(base: Option<String>) -> ChatOptions {
        ChatOptions {
            system_prompt: base,
            temperature: None,
            context_len: None,
            thinking: true,
        }
    }

    #[test]
    fn injection_carries_the_index_and_one_shot_never_enabled_content() {
        let scratch = Scratch::open("injection");
        let on = scratch.import_markdown("alpha", "alpha does things", "alpha body", true);
        scratch.import_markdown("beta", "beta does things", "beta body", false);

        // Plain send: the index card rides, the enabled skill's body and
        // the disabled skill stay out entirely.
        let mut plain = options(Some("base prompt".into()));
        apply_skill_injection(&scratch.store, &scratch.skills, &mut plain, None, false).unwrap();
        let prompt = plain.system_prompt.unwrap();
        assert!(prompt.starts_with("base prompt"));
        assert!(prompt.contains("## Skills"));
        assert!(prompt.contains("alpha does things"));
        assert!(!prompt.contains("alpha body"));
        assert!(!prompt.contains("beta does things"));

        // One-shot invoked skill: its content joins for this request only.
        let mut invoked = options(None);
        apply_skill_injection(&scratch.store, &scratch.skills, &mut invoked, Some(on.id), false)
            .unwrap();
        let prompt = invoked.system_prompt.unwrap();
        assert!(prompt.contains("## Skills"));
        assert!(prompt.contains("## Active skills"));
        assert!(prompt.contains("alpha body"));
        assert!(!prompt.contains("beta body"));
    }
}
