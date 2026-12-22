pub mod agent;
pub mod collision;
pub mod mcp;
pub mod tools;
pub mod commands;
pub mod gateway;
pub mod skills;
pub mod store;
pub mod terminal;
pub mod updater_probe;

use std::collections::HashMap;
use std::sync::atomic::AtomicU64;
use std::sync::Mutex;

use tauri::Manager;

use gateway::{AbortFlag, Gateway};

/// Shared application state — the Store is the single owner of the SQLite
/// file, the SkillStore the single owner of the skill library directory,
/// the Gateway the single owner of model-server connections.
pub struct AppState {
    pub store: Mutex<store::Store>,
    pub skills: skills::SkillStore,
    pub gateway: Gateway,
    /// Monotonic id source for in-flight generations.
    pub next_generation: AtomicU64,
    /// Stop signals for generations currently streaming.
    pub generations: Mutex<HashMap<u64, AbortFlag>>,
    /// Permission asks (issue #28) waiting for the user's decision, keyed by
    /// request id. Both pipelines register here: the CLI agent path (the
    /// answer travels to the child's stdin) and the server tool loop (the
    /// answer travels through a oneshot).
    pub permissions: Mutex<HashMap<String, commands::PendingPermission>>,
    /// Who is working where (issues #38–#41): conversation id → its live
    /// agent run { effective cwd, brain, generation }. In-memory only —
    /// runs die with the app.
    pub runs: Mutex<collision::RunRegistry>,
    /// Per-conversation worktree overrides (issue #39): the sibling copy
    /// the conversation's agent runs execute in. A tokio mutex because it
    /// is held across the worktree's async git setup. In-memory only: a
    /// restart loses the override, the worktree stays on disk.
    pub worktrees: tokio::sync::Mutex<collision::WorktreeOverrides>,
    /// The app handle, captured at setup so deep in the send pipeline
    /// (`stream_reply`, the agent event closure, `ask_permission`) can emit
    /// the global `conversation-lifecycle` event without an `AppHandle`
    /// threaded through every signature.
    pub app: std::sync::OnceLock<tauri::AppHandle>,
    /// The MCP client stack (v0.1.4): per-server connection state, tool
    /// listing and `server__tool` calls; pushes `mcp-status-changed` events.
    pub mcp: mcp::McpManager,
    /// PTY sessions for the Details sidebar's Terminal tab (issue #84). The
    /// hub is its own lock-free owner — never wrapped in the outer Mutex.
    pub terminal: terminal::TerminalHub,
}

/// The pre-flight the frontend runs BEFORE touching the updater plugin
/// (issue #33): "unconfigured" and "no-release" are quiet expected states,
/// not errors — see updater_probe.rs for the reasoning.
#[tauri::command]
async fn updater_status(app: tauri::AppHandle) -> updater_probe::UpdaterStatus {
    if !updater_probe::pubkey_configured(&app) {
        return updater_probe::UpdaterStatus::Unconfigured;
    }
    updater_probe::probe_latest_json(&app).await
}

#[cfg_attr(mobile, tauri::mobile_entry_point)]
pub fn run() {
    tauri::Builder::default()
        .plugin(tauri_plugin_dialog::init())
        .plugin(tauri_plugin_opener::init())
        .plugin(tauri_plugin_updater::Builder::new().build())
        .plugin(tauri_plugin_process::init())
        .plugin(tauri_plugin_notification::init())
        .setup(|app| {
            let data_dir = app.path().app_data_dir()?;
            let store = store::Store::open(&data_dir.join("klepai.db"))?;
            // The skill library lives in the global ~/.klepai/skills (v0.1.3
            // PO fix, issue #69) — the .claude/.codex convention. A pre-move
            // install carries its user skills in the app-data directory:
            // one migration copies them over and repoints the store rows;
            // without a resolvable home the legacy location keeps working.
            let legacy_skills_dir = data_dir.join("skills");
            let skills_dir =
                skills::user_skills_dir().unwrap_or_else(|| legacy_skills_dir.clone());
            let skills = skills::SkillStore::open_migrated(&store, &legacy_skills_dir, &skills_dir)?;
            // Terminal sessions (issue #84): PTY events ride the global
            // emitter, best-effort like every notify surface — a failed
            // emit must never take the shell down.
            let terminal = terminal::TerminalHub::new();
            let sink_handle = app.handle().clone();
            terminal.set_sink(Box::new(move |event| {
                let name = match event {
                    terminal::TerminalEvent::Output { .. } => terminal::TERMINAL_OUTPUT_EVENT,
                    terminal::TerminalEvent::Exit { .. } => terminal::TERMINAL_EXIT_EVENT,
                };
                if let Err(error) = tauri::Emitter::emit(&sink_handle, name, event) {
                    eprintln!("terminal emit failed kind={name}: {error}");
                }
            }));
            app.manage(AppState {
                store: Mutex::new(store),
                skills,
                gateway: Gateway::new()?,
                next_generation: AtomicU64::new(1),
                generations: Mutex::new(HashMap::new()),
                permissions: Mutex::new(HashMap::new()),
                runs: Mutex::new(HashMap::new()),
                worktrees: tokio::sync::Mutex::new(HashMap::new()),
                app: std::sync::OnceLock::from(app.handle().clone()),
                mcp: mcp::McpManager::new(Some(app.handle().clone())),
                terminal,
            });
            // Startup connect pass (v0.1.4): every enabled MCP server races
            // concurrently, one `mcp-status-changed` event per flip. Spawned
            // — it never blocks setup, the UI, the composer or any send.
            {
                let state = app.state::<AppState>();
                let manager = state.mcp.clone();
                let enabled = state
                    .store
                    .lock()
                    .ok()
                    .and_then(|store| store.list_mcp_servers().ok())
                    .map(|servers| {
                        servers
                            .into_iter()
                            .filter(|server| server.enabled)
                            .collect::<Vec<_>>()
                    })
                    .unwrap_or_default();
                tauri::async_runtime::spawn(async move {
                    manager.connect_all(&enabled).await;
                });
            }
            Ok(())
        })
        .invoke_handler(tauri::generate_handler![
            commands::add_server,
            commands::list_servers,
            commands::update_server,
            commands::delete_server,
            commands::list_server_models,
            commands::add_mcp_server,
            commands::list_mcp_servers,
            commands::update_mcp_server,
            commands::delete_mcp_server,
            commands::set_mcp_server_enabled,
            commands::mcp_status,
            commands::mcp_reconnect,
            commands::mcp_sign_in,
            commands::create_conversation,
            commands::list_conversations,
            commands::get_conversation,
            commands::rename_conversation,
            commands::delete_conversation,
            commands::set_conversation_model,
            commands::set_conversation_mode,
            commands::set_conversation_unrestricted,
            commands::set_conversation_agent,
            commands::set_conversation_brain,
            commands::list_agent_skills,
            commands::save_attachment,
            commands::save_export,
            commands::read_attachment_data_url,
            commands::list_cli_models,
            commands::list_messages,
            commands::get_settings,
            commands::set_default_model,
            commands::set_default_system_prompt,
            commands::set_conversation_settings,
            commands::send_message,
            commands::send_agent_message,
            commands::regenerate,
            commands::list_variants,
            commands::show_variant,
            commands::edit_message,
            commands::stop_generation,
            commands::delete_message,
            commands::fork_conversation,
            commands::search_messages,
            commands::list_project_files,
            commands::import_skill,
            commands::list_skills,
            commands::set_skill_enabled,
            commands::get_skill_content,
            commands::save_skill_content,
            commands::rename_skill,
            commands::delete_skill,
            commands::list_allowed_commands,
            commands::delete_allowed_command,
            commands::respond_permission,
            commands::check_agent_collision,
            commands::resolve_worktree,
            commands::terminal_spawn,
            commands::terminal_write,
            commands::terminal_resize,
            commands::terminal_kill,
            updater_status,
        ])
        .run(tauri::generate_context!())
        .expect("error while running tauri application");
}
