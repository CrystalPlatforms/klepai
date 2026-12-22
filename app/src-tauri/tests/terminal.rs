//! The terminal hub (issue #84): PTY sessions behind the `terminal.rs` deep
//! module, with the Tauri event emission reduced to an injectable sink so
//! the behaviorally interesting parts — spawn/write/resize/exit — run in a
//! plain test process.
//!
//! Assumptions these tests encode:
//! - `TerminalEvent::Output` carries the session id and the PTY bytes
//!   base64-encoded (JSON-safe transport; the webview decodes them before
//!   writing to xterm.js). `TerminalEvent::Exit` carries only the id.
//! - A spawned session runs the user's login shell: typing a command into
//!   the PTY produces output events whose decoded bytes contain the echoed
//!   input AND the command's output — the contract the Terminal tab's
//!   rendering relies on.
//! - The event names the frontend listens for are exactly
//!   `terminal-output` / `terminal-exit` — the constants ARE the contract
//!   (same reasoning as LIFECYCLE_EVENT in lifecycle.rs).
//! - NOT tested here: the real Tauri emission (commands.rs wires the sink
//!   to `app.emit` — compile-checked and HITL-verified), window resize
//!   pixel behavior, Windows ConPty specifics (CI runs on macOS/Linux).

use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use base64::Engine;

use klepai_lib::terminal::{TerminalEvent, TerminalHub, TERMINAL_EXIT_EVENT, TERMINAL_OUTPUT_EVENT};

/// A sink that collects every event for inspection.
fn collector() -> (
    Box<dyn Fn(&TerminalEvent) + Send + Sync>,
    Arc<Mutex<Vec<TerminalEvent>>>,
) {
    let events: Arc<Mutex<Vec<TerminalEvent>>> = Arc::new(Mutex::new(Vec::new()));
    let sink_events = Arc::clone(&events);
    let sink = Box::new(move |event: &TerminalEvent| {
        sink_events.lock().unwrap().push(event.clone());
    });
    (sink, events)
}

/// Waits up to `timeout` for the collected events to satisfy `predicate`
/// (PTY output races the test — poll, don't sleep-and-hope).
fn wait_for(
    events: &Arc<Mutex<Vec<TerminalEvent>>>,
    predicate: impl Fn(&TerminalEvent) -> bool,
    timeout: Duration,
) -> bool {
    let deadline = Instant::now() + timeout;
    while Instant::now() < deadline {
        if events.lock().unwrap().iter().any(&predicate) {
            return true;
        }
        std::thread::sleep(Duration::from_millis(50));
    }
    events.lock().unwrap().iter().any(&predicate)
}

/// Decodes the base64 payload of an Output event to raw bytes.
fn decoded(event: &TerminalEvent) -> String {
    match event {
        TerminalEvent::Output { data, .. } => String::from_utf8_lossy(
            &base64::engine::general_purpose::STANDARD
                .decode(data)
                .expect("output payload must be valid base64"),
        )
        .into_owned(),
        TerminalEvent::Exit { .. } => String::new(),
    }
}

#[test]
fn a_spawned_session_streams_shell_output_to_the_sink() {
    let hub = TerminalHub::new();
    let (sink, events) = collector();
    hub.set_sink(sink);

    let id = hub.spawn(80, 24).expect("spawn should open a PTY session");

    hub.write(id, "echo klepai-pty-alive\r")
        .expect("write should reach the shell");

    // The PTY echoes typed input and runs the command — the marker must
    // appear in the decoded output stream, proving the whole path:
    // write → pty → shell → pty → reader thread → sink.
    let got_marker = wait_for(
        &events,
        |event| match event {
            TerminalEvent::Output { id: event_id, .. } => {
                *event_id == id && decoded(event).contains("klepai-pty-alive")
            }
            _ => false,
        },
        Duration::from_secs(10),
    );
    assert!(
        got_marker,
        "no output event carried the echoed marker; events: {events:?}"
    );

    hub.kill(id).ok();
}

#[test]
fn the_output_event_name_is_the_frontend_contract() {
    assert_eq!(TERMINAL_OUTPUT_EVENT, "terminal-output");
    assert_eq!(TERMINAL_EXIT_EVENT, "terminal-exit");
}

#[test]
fn resize_reaches_the_shell() {
    let hub = TerminalHub::new();
    let (sink, events) = collector();
    hub.set_sink(sink);

    let id = hub.spawn(80, 24).expect("spawn should open a PTY session");
    hub.resize(id, 100, 40)
        .expect("resize should fit the PTY to the surface");

    // `stty size` prints "rows cols" — the only honest proof the resize
    // crossed the PTY into the shell's termios, not just into our struct.
    hub.write(id, "stty size\r").expect("write should reach the shell");
    let got_size = wait_for(
        &events,
        |event| match event {
            TerminalEvent::Output { id: event_id, .. } => {
                *event_id == id && decoded(event).contains("40 100")
            }
            _ => false,
        },
        Duration::from_secs(10),
    );
    assert!(
        got_size,
        "the shell never reported the resized geometry; events: {events:?}"
    );

    hub.kill(id).ok();
}

#[test]
fn a_natural_exit_announces_itself_and_closes_the_session() {
    let hub = TerminalHub::new();
    let (sink, events) = collector();
    hub.set_sink(sink);

    let id = hub.spawn(80, 24).expect("spawn should open a PTY session");
    hub.write(id, "exit\r").expect("write should reach the shell");

    let got_exit = wait_for(
        &events,
        |event| matches!(event, TerminalEvent::Exit { id: event_id } if *event_id == id),
        Duration::from_secs(10),
    );
    assert!(got_exit, "the shell's exit never produced an Exit event");

    // The session is gone — every follow-up call reports it instead of
    // silently no-oping.
    assert!(hub.write(id, "echo hi\r").is_err(), "write after exit must error");
}

#[test]
fn a_killed_session_emits_no_exit_event_and_refuses_writes() {
    let hub = TerminalHub::new();
    let (sink, events) = collector();
    hub.set_sink(sink);

    let id = hub.spawn(80, 24).expect("spawn should open a PTY session");
    hub.kill(id).expect("killing a live session should work");

    // Killing again (or writing) targets a session that no longer exists.
    assert!(hub.kill(id).is_err(), "double kill must error");
    assert!(hub.write(id, "echo hi\r").is_err(), "write after kill must error");

    // The kill was the caller's own doing — no Exit announcement may follow
    // (in-flight Output chunks may still land; only Exit is forbidden).
    assert!(
        !wait_for(
            &events,
            |event| matches!(event, TerminalEvent::Exit { id: event_id } if *event_id == id),
            Duration::from_millis(700),
        ),
        "a killed session must not announce an exit"
    );
}
