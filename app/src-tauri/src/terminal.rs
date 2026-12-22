//! The terminal hub (issue #84): PTY sessions for the Details sidebar's
//! Terminal tab.
//!
//! Deep module like `updater_probe.rs`: the hub owns everything about
//! spawning shells and streaming PTY bytes; the Tauri layer (commands.rs)
//! wires one injectable sink to `app.emit` and exposes four commands
//! (spawn / write / resize / kill). Tests swap the sink for a collector, so
//! the behaviorally interesting parts run without a Tauri app handle.
//!
//! Transport: PTY output is raw bytes, but Tauri events ride JSON — chunks
//! are base64-encoded by the reader thread and decoded by the webview
//! before writing to xterm.js (see lib/terminal.ts). A UTF-8 sequence split
//! across chunk boundaries survives, unlike lossy string conversion.
//!
//! Lifecycle: one session per Terminal tab, killed only by the user (Restart
//! button) or app exit. A natural shell exit (`exit` / Ctrl-D) surfaces as
//! `TerminalEvent::Exit` so the UI can offer a fresh session.

use std::collections::HashMap;
use std::io::{Read, Write};
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::{Arc, Mutex};

use base64::Engine;
use portable_pty::{native_pty_system, CommandBuilder, MasterPty, PtySize};

/// The global Tauri event carrying PTY output:
/// `{ "kind": "output", "id": <session>, "data": "<base64>" }`.
pub const TERMINAL_OUTPUT_EVENT: &str = "terminal-output";
/// The global Tauri event for a session that ended on its own:
/// `{ "kind": "exit", "id": <session> }`.
pub const TERMINAL_EXIT_EVENT: &str = "terminal-exit";

/// One terminal event as it travels to the frontend. `data` is base64 of
/// the raw PTY bytes.
#[derive(Clone, Debug, PartialEq, Eq, serde::Serialize)]
#[serde(tag = "kind", rename_all = "snake_case")]
pub enum TerminalEvent {
    Output { id: u64, data: String },
    Exit { id: u64 },
}

/// One live PTY session: the master end (resizable, its drop closes the
/// slave and ends the shell), the shared writer, and the flag the reader
/// thread checks before announcing an exit (set by `kill` — a killed
/// session's exit is the caller's own doing, not news).
struct Session {
    master: Box<dyn MasterPty + Send>,
    writer: Arc<Mutex<Box<dyn Write + Send>>>,
    exited: Arc<AtomicBool>,
}

/// Everything the hub owns, behind one Arc so reader threads can emit and
/// reap without borrowing the hub.
struct HubInner {
    sink: Mutex<Option<Arc<dyn Fn(&TerminalEvent) + Send + Sync>>>,
    sessions: Mutex<HashMap<u64, Session>>,
    next_id: AtomicU64,
}

/// The deep module: spawn/write/resize/kill over real PTYs, events delivered
/// through the sink. Cheap to clone; all methods take `&self` so it can sit
/// in `AppState` without an outer mutex.
#[derive(Clone)]
pub struct TerminalHub {
    inner: Arc<HubInner>,
}

impl TerminalHub {
    pub fn new() -> Self {
        Self {
            inner: Arc::new(HubInner {
                sink: Mutex::new(None),
                sessions: Mutex::new(HashMap::new()),
                next_id: AtomicU64::new(1),
            }),
        }
    }

    /// Installs the event sink (commands.rs wires `app.emit` here). Events
    /// emitted before an install — and when the sink is absent — are
    /// dropped, never crash.
    pub fn set_sink(&self, sink: Box<dyn Fn(&TerminalEvent) + Send + Sync>) {
        *self.inner.sink.lock().unwrap() = Some(Arc::from(sink));
    }

    /// Spawns the user's login shell in a fresh PTY and starts its reader
    /// thread. Returns the session id every other call takes.
    pub fn spawn(&self, cols: u16, rows: u16) -> Result<u64, String> {
        let pty_system = native_pty_system();
        let pair = pty_system
            .openpty(PtySize {
                rows,
                cols,
                pixel_width: 0,
                pixel_height: 0,
            })
            .map_err(|e| format!("failed to open a PTY: {e}"))?;

        let mut cmd = CommandBuilder::new(default_shell());
        if let Some(home) = home_dir() {
            cmd.cwd(home);
        }
        for arg in login_args() {
            cmd.arg(arg);
        }
        let mut child = pair
            .slave
            .spawn_command(cmd)
            .map_err(|e| format!("failed to spawn the shell: {e}"))?;

        // take_writer hands out the master's write end exactly once — wrap
        // it so concurrent `write` commands serialize without holding the
        // sessions lock.
        let writer = pair
            .master
            .take_writer()
            .map_err(|e| format!("failed to open the PTY writer: {e}"))?;
        let reader = pair
            .master
            .try_clone_reader()
            .map_err(|e| format!("failed to open the PTY reader: {e}"))?;

        let id = self.inner.next_id.fetch_add(1, Ordering::Relaxed);
        let exited = Arc::new(AtomicBool::new(false));
        self.inner.sessions.lock().unwrap().insert(
            id,
            Session {
                master: pair.master,
                writer: Arc::new(Mutex::new(writer)),
                exited: Arc::clone(&exited),
            },
        );

        // The reader thread streams until the shell closes the PTY (natural
        // exit), reaps the child, then — unless a kill already claimed the
        // exit — removes the session and announces it.
        let inner = Arc::clone(&self.inner);
        std::thread::spawn(move || {
            read_loop(reader, &inner, id);
            let _ = child.wait(); // reap, no handle kept
            if !exited.swap(true, Ordering::SeqCst) {
                inner.sessions.lock().unwrap().remove(&id);
                emit_inner(&inner, TerminalEvent::Exit { id });
            }
        });

        Ok(id)
    }

    /// Feeds user keystrokes (raw string from xterm.js `onData`) into the
    /// shell. A session that ended or was killed is an error, not a panic.
    pub fn write(&self, id: u64, data: &str) -> Result<(), String> {
        let writer = {
            let sessions = self.inner.sessions.lock().unwrap();
            let session = sessions
                .get(&id)
                .ok_or_else(|| format!("no terminal session {id}"))?;
            Arc::clone(&session.writer)
        };
        let mut writer_guard = writer.lock().unwrap();
        writer_guard
            .write_all(data.as_bytes())
            .and_then(|()| writer_guard.flush())
            .map_err(|e| format!("terminal session {id} is gone: {e}"))
    }

    /// Ends a session the user is done with (Restart button, app exit).
    /// Dropping the master closes the PTY; the shell dies with it. Unlike a
    /// natural exit this emits no Exit event — the caller asked for it.
    pub fn kill(&self, id: u64) -> Result<(), String> {
        let session = self
            .inner
            .sessions
            .lock()
            .unwrap()
            .remove(&id)
            .ok_or_else(|| format!("no terminal session {id}"))?;
        session.exited.store(true, Ordering::SeqCst);
        drop(session); // master drop closes the fd; reader thread unwinds silently
        Ok(())
    }

    /// Resizes the PTY (cols/rows from the fitted xterm.js surface). A
    /// missing session is an error — the shell died mid-drag, the UI
    /// recovers on the next keystroke.
    pub fn resize(&self, id: u64, cols: u16, rows: u16) -> Result<(), String> {
        let sessions = self.inner.sessions.lock().unwrap();
        let session = sessions
            .get(&id)
            .ok_or_else(|| format!("no terminal session {id}"))?;
        session
            .master
            .resize(PtySize {
                rows,
                cols,
                pixel_width: 0,
                pixel_height: 0,
            })
            .map_err(|e| format!("resize failed for session {id}: {e}"))
    }
}

/// Drains the PTY master into Output events until EOF.
fn read_loop(
    mut reader: Box<dyn Read + Send>,
    inner: &Arc<HubInner>,
    id: u64,
) {
    let mut buf = [0u8; 8192];
    loop {
        match reader.read(&mut buf) {
            Ok(0) => break, // EOF — the shell closed the PTY
            Ok(n) => {
                let data = base64::engine::general_purpose::STANDARD.encode(&buf[..n]);
                emit_inner(inner, TerminalEvent::Output { id, data });
            }
            Err(_) => break,
        }
    }
}

fn emit_inner(inner: &Arc<HubInner>, event: TerminalEvent) {
    if let Some(sink) = inner.sink.lock().unwrap().as_ref() {
        sink(&event);
    }
}

/// The shell to run: the user's `$SHELL`, with per-OS fallbacks.
fn default_shell() -> String {
    std::env::var("SHELL").unwrap_or_else(|_| {
        if cfg!(target_os = "windows") {
            "powershell.exe".to_string()
        } else {
            "/bin/bash".to_string()
        }
    })
}

/// Login flags so a GUI-spawned shell still sources the user's profile —
/// a plain non-login shell from a macOS app bundle misses the PATH the
/// user's CLI tools live on.
fn login_args() -> Vec<String> {
    if cfg!(target_os = "windows") {
        return Vec::new();
    }
    let shell = default_shell();
    match shell.rsplit('/').next().unwrap_or(&shell) {
        "zsh" | "bash" | "sh" => vec!["-l".to_string()],
        "fish" => vec!["--login".to_string()],
        _ => Vec::new(),
    }
}

fn home_dir() -> Option<String> {
    if cfg!(target_os = "windows") {
        std::env::var("USERPROFILE").ok()
    } else {
        std::env::var("HOME").ok()
    }
}

impl Default for TerminalHub {
    fn default() -> Self {
        Self::new()
    }
}
