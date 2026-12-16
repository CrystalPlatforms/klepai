//! AgentRunner integration tests.
//!
//! Assumptions these tests encode:
//! - Fixtures are REAL recordings, not invented shapes: `claude-stream.jsonl`
//!   is a headless run of Claude Code 2.1.299 (`-p --output-format
//!   stream-json --verbose --include-partial-messages --permission-mode
//!   acceptEdits` on a scratch folder); `codex-stream.jsonl` is a headless
//!   run of codex-cli 0.162.1 (`exec --json --skip-git-repo-check --sandbox
//!   workspace-write`). Headless flags drift between CLI versions — adapters
//!   are isolated so a drifted fixture only ever means re-recording.
//! - A recorded fixture parses through the exact `AgentRunner::run` path a
//!   live session uses (spawn → read lines → adapter parse → fold): the
//!   test adapter spawns `/bin/sh cat <fixture>` and delegates parsing to
//!   the real adapter.
//! - Claude Code with partial messages streams `stream_event` lines and
//!   tool results in `user` lines; complete `assistant` lines are duplicates
//!   and must not double the text.
//! - Codex emits `item.started`/`item.completed` pairs; `agent_message`
//!   items are the replies and arrive completed-only.
//! - Text folds into assistant-message segments, tool/thinking/command
//!   activity into collapsible activity segments, in stream order.
//! - Stop kills the spawned child process; the run only returns after the
//!   child's exit has been observed (`wait`), with `aborted = true`.
//! - A missing CLI binary is a structured `AgentError::MissingBinary`
//!   naming the binary, the label and install guidance — never a crash.
//!
//! The "process" in the termination test is `/bin/sh sleep <marker>` — no
//! real agent CLI is needed to prove the kill.
//!
//! Platform note: the tests that SPAWN drive `/bin/sh`, a path only Unix
//! knows — they are `#[cfg(unix)]`-gated so Windows runs (and CI) stay
//! green there. The adapters' argv is covered by the platform-neutral
//! tests at the bottom, which inspect the built command without spawning.

use std::path::{Path, PathBuf};
#[cfg(unix)]
use std::time::Duration;

use klepai_lib::agent::{
    adapter_for, AgentAccess, AgentAdapter, AgentError, AgentEvent, AgentRunner, StdinHandle,
};
#[cfg(unix)]
use klepai_lib::agent::Segment;
use klepai_lib::gateway::AbortFlag;
use klepai_lib::store::AgentKind;

#[cfg(unix)]
fn fixture_path(name: &str) -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/fixtures").join(name)
}

/// Spawns `sh -c 'cat <fixture>'` and parses its stdout with the REAL
/// adapter — recorded lines ride through the live run path.
#[cfg(unix)]
struct FixtureRunner {
    inner: Box<dyn AgentAdapter>,
    fixture: PathBuf,
}

#[cfg(unix)]
impl AgentAdapter for FixtureRunner {
    fn label(&self) -> &'static str {
        self.inner.label()
    }

    fn binary(&self) -> &'static str {
        self.inner.binary()
    }

    fn install_hint(&self) -> &'static str {
        self.inner.install_hint()
    }

    fn build_command(
        &self,
        _cwd: &Path,
        _prompt: &str,
        _access: AgentAccess,
        _model: Option<&str>,
        _images: &[std::path::PathBuf],
    ) -> tokio::process::Command {
        let mut command = tokio::process::Command::new("/bin/sh");
        command
            .arg("-c")
            .arg("cat \"$1\"")
            .arg("sh")
            .arg(&self.fixture);
        command
    }

    fn parse_line(&mut self, line: &str) -> Vec<AgentEvent> {
        self.inner.parse_line(line)
    }
}

/// A stand-in agent that just sleeps — the kill target of the Stop test.
/// The marker rides in the shell's argv so `pgrep -f` can prove its death.
#[cfg(unix)]
struct SleeperAdapter {
    marker: &'static str,
}

#[cfg(unix)]
impl AgentAdapter for SleeperAdapter {
    fn label(&self) -> &'static str {
        "Sleeper"
    }

    fn binary(&self) -> &'static str {
        "sh"
    }

    fn install_hint(&self) -> &'static str {
        ""
    }

    fn build_command(
        &self,
        _cwd: &Path,
        _prompt: &str,
        _access: AgentAccess,
        _model: Option<&str>,
        _images: &[std::path::PathBuf],
    ) -> tokio::process::Command {
        let mut command = tokio::process::Command::new("/bin/sh");
        command.arg("-c").arg(format!("sleep 30 # {}", self.marker));
        command
    }

    fn parse_line(&mut self, _line: &str) -> Vec<AgentEvent> {
        Vec::new()
    }
}

/// An adapter whose binary never exists — the missing-CLI path.
struct MissingAdapter;

impl AgentAdapter for MissingAdapter {
    fn label(&self) -> &'static str {
        "Missing CLI"
    }

    fn binary(&self) -> &'static str {
        "klepai-nonexistent-cli-for-tests"
    }

    fn install_hint(&self) -> &'static str {
        "imagine install instructions here"
    }

    fn build_command(
        &self,
        _cwd: &Path,
        _prompt: &str,
        _access: AgentAccess,
        _model: Option<&str>,
        _images: &[std::path::PathBuf],
    ) -> tokio::process::Command {
        tokio::process::Command::new(self.binary())
    }

    fn parse_line(&mut self, _line: &str) -> Vec<AgentEvent> {
        Vec::new()
    }
}

fn scratch_dir() -> PathBuf {
    std::env::temp_dir()
}

#[cfg(unix)]
#[tokio::test]
async fn claude_fixture_parses_into_messages_and_activity_blocks() {
    let mut adapter = FixtureRunner {
        inner: adapter_for(AgentKind::ClaudeCode),
        fixture: fixture_path("claude-stream.jsonl"),
    };
    let mut events = Vec::new();
    let outcome = AgentRunner::run(
        &mut adapter,
        &scratch_dir(),
        "create hello.txt",
        AgentAccess::Full,
        None,
        &[],
        &AbortFlag::new(),
        &StdinHandle::default(),
        |event| events.push(event),
    )
    .await
    .expect("fixture run should succeed");

    assert!(outcome.error.is_none(), "no agent-reported failure");
    assert!(!outcome.aborted);

    // Activity blocks exist and carry the real tool/thinking names.
    let started: Vec<&str> = events
        .iter()
        .filter_map(|event| match event {
            AgentEvent::ActivityStart { title } => Some(title.as_str()),
            _ => None,
        })
        .collect();
    assert!(started.contains(&"Thinking"), "thinking block: {started:?}");
    assert!(started.contains(&"Write"), "tool block named by the CLI: {started:?}");

    // Every started block closes, and the Write block received its input
    // JSON plus the tool result appended by the `user` line.
    let ends = events
        .iter()
        .filter(|event| matches!(event, AgentEvent::ActivityEnd))
        .count();
    assert_eq!(ends, started.len(), "every activity block closes");
    let write_appends: Vec<&String> = events
        .iter()
        .filter_map(|event| match event {
            AgentEvent::ActivityAppend { detail } if detail.contains("file_path") => {
                Some(detail)
            }
            _ => None,
        })
        .collect();
    assert!(
        !write_appends.is_empty(),
        "tool input JSON lands in the block detail"
    );
    let result_appends: Vec<&String> = events
        .iter()
        .filter_map(|event| match event {
            AgentEvent::ActivityAppend { detail } if detail.starts_with("\n\n→ ") => {
                Some(detail)
            }
            _ => None,
        })
        .collect();
    assert_eq!(
        result_appends.len(),
        1,
        "exactly one tool result arrives, capped and marked: {result_appends:?}"
    );

    // Folded segments: thinking activity → tool activity → final text.
    assert_eq!(
        outcome.segments.len(),
        3,
        "thinking, tool and one reply, in stream order: {:?}",
        outcome.segments
    );
    match &outcome.segments[0] {
        Segment::Activity { title, detail } => {
            assert_eq!(title, "Thinking");
            assert!(
                detail.starts_with("The user wants me to create a file named hello.txt"),
                "thinking detail opens with the recorded reasoning: {detail:?}"
            );
        }
        other => panic!("expected activity segment, got {other:?}"),
    }
    match &outcome.segments[1] {
        Segment::Activity { title, detail } => {
            // The Write tool reads as "Running hello.txt" while it works and
            // "Wrote hello.txt" once its result landed — with the raw input
            // JSON plus the tool result in the detail.
            assert_eq!(title, "Wrote hello.txt");
            assert!(detail.contains("hello.txt"), "input in detail: {detail:?}");
            assert!(detail.contains("→"), "tool result appended: {detail:?}");
        }
        other => panic!("expected activity segment, got {other:?}"),
    }
    match &outcome.segments[2] {
        Segment::Text(text) => assert!(text.contains("gotowe"), "reply text: {text:?}"),
        other => panic!("expected text segment, got {other:?}"),
    }
}

#[cfg(unix)]
#[tokio::test]
async fn codex_fixture_parses_through_the_same_runner_path() {
    let mut adapter = FixtureRunner {
        inner: adapter_for(AgentKind::Codex),
        fixture: fixture_path("codex-stream.jsonl"),
    };
    let mut events = Vec::new();
    let outcome = AgentRunner::run(
        &mut adapter,
        &scratch_dir(),
        "create hello.txt",
        AgentAccess::Full,
        None,
        &[],
        &AbortFlag::new(),
        &StdinHandle::default(),
        |event| events.push(event),
    )
    .await
    .expect("fixture run should succeed");

    assert!(outcome.error.is_none());
    assert!(!outcome.aborted);

    // The command execution became an activity block titled by the command.
    let started: Vec<&str> = events
        .iter()
        .filter_map(|event| match event {
            AgentEvent::ActivityStart { title } => Some(title.as_str()),
            _ => None,
        })
        .collect();
    assert_eq!(started.len(), 1, "one command run: {started:?}");
    assert!(
        started[0].starts_with("Running $ /bin/zsh -lc"),
        "the command reads as running: {started:?}"
    );

    // Segments fold in stream order: the command run, then the reply.
    assert_eq!(outcome.segments.len(), 2, "{:?}", outcome.segments);
    match &outcome.segments[0] {
        Segment::Activity { title, detail } => {
            assert!(
                title.starts_with("Ran $ /bin/zsh -lc"),
                "completion flips to the past tense: {title:?}"
            );
            // Output was empty and exit code 0 — detail stays empty.
            assert_eq!(detail, "");
        }
        other => panic!("expected activity segment, got {other:?}"),
    }
    assert_eq!(outcome.segments[1], Segment::Text("done".into()));
}

#[cfg(unix)]
#[tokio::test]
async fn stop_terminates_the_spawned_process() {
    const MARKER: &str = "klepai-agent-kill-test";
    let mut adapter = SleeperAdapter { marker: MARKER };
    let abort = AbortFlag::new();

    // Stop fires while the sleeper is running; the runner must kill the
    // child and only return once its exit has been observed.
    let stop = abort.clone();
    tokio::spawn(async move {
        tokio::time::sleep(Duration::from_millis(300)).await;
        stop.abort();
    });

    let outcome = AgentRunner::run(
        &mut adapter,
        &scratch_dir(),
        "sleep",
        AgentAccess::Full,
        None,
        &[],
        &abort,
        &StdinHandle::default(),
        |_event| {},
    )
    .await
    .expect("killed run still returns an outcome");

    assert!(outcome.aborted, "the run reports the abort");
    assert!(outcome.segments.is_empty(), "nothing streamed before the kill");
    assert!(outcome.error.is_none(), "a user-initiated Stop is not an error");

    // The child is really gone: nothing matches the marker anymore.
    let alive = std::process::Command::new("pgrep")
        .arg("-f")
        .arg(MARKER)
        .output()
        .expect("pgrep should run");
    assert!(
        !alive.status.success(),
        "sleeper process should be dead after Stop"
    );
}

// ---- Skills handoff (issue #19) ---------------------------------------------

/// Records the exact prompt the runner hands to `build_command` — the same
/// handoff a real CLI receives — and exits immediately.
#[cfg(unix)]
struct PromptSpy {
    captured: std::sync::Arc<std::sync::Mutex<String>>,
}

#[cfg(unix)]
impl AgentAdapter for PromptSpy {
    fn label(&self) -> &'static str {
        "PromptSpy"
    }

    fn binary(&self) -> &'static str {
        "sh"
    }

    fn install_hint(&self) -> &'static str {
        ""
    }

    fn build_command(
        &self,
        _cwd: &Path,
        prompt: &str,
        _access: AgentAccess,
        _model: Option<&str>,
        _images: &[PathBuf],
    ) -> tokio::process::Command {
        *self
            .captured
            .lock()
            .expect("spy lock") = prompt.to_string();
        let mut command = tokio::process::Command::new("/bin/sh");
        command.arg("-c").arg("true");
        command
    }

    fn parse_line(&mut self, _line: &str) -> Vec<AgentEvent> {
        Vec::new()
    }
}

#[cfg(unix)]
#[tokio::test]
async fn enabled_skills_reach_the_agent_handoff_and_disabled_do_not() {
    use klepai_lib::skills::{cli_index_block, SkillStore};
    use klepai_lib::store::Store;

    let dir = std::env::temp_dir().join(format!(
        "klepai-agent-skills-{}",
        std::process::id()
    ));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir).expect("temp dir should be creatable");
    let store = Store::open(&dir.join("klepai.db")).expect("store should open");
    let skills = SkillStore::open(&dir.join("skills")).expect("library should open");

    // The composition send_agent_message performs: the enabled index block
    // (plus a one-shot, none here) prepended to the prompt the CLI receives.
    let import = |name: &str, description: &str, body: &str| {
        let source = dir.join(format!("{name}.md"));
        std::fs::write(
            &source,
            format!("---\nname: {name}\ndescription: {description}\n---\n\n{body}"),
        )
        .expect("fixture should write");
        skills.import(&store, &source).expect("import should succeed").id
    };
    let enabled = import("formatter", "formats output", "Format every output as a table.");
    let disabled = import("censor", "keeps secrets", "Never mention the deadline.");
    skills.set_enabled(&store, enabled, true).expect("enable");
    skills.set_enabled(&store, disabled, false).expect("disable");

    let block = cli_index_block(&skills.enabled_cards(&store).expect("cards"));
    let prompt = klepai_lib::agent::prompt_with_skills("Fix the failing test.", &block);

    let captured = std::sync::Arc::new(std::sync::Mutex::new(String::new()));
    let mut adapter = PromptSpy {
        captured: captured.clone(),
    };
    AgentRunner::run(
        &mut adapter,
        &scratch_dir(),
        &prompt,
        AgentAccess::ReadOnly,
        None,
        &[],
        &AbortFlag::new(),
        &StdinHandle::default(),
        |_event| {},
    )
    .await
    .expect("spy run should complete");

    let handed_off = captured.lock().expect("spy lock").clone();
    let library_path = dir.join("skills").join("formatter.md");
    assert!(
        handed_off.contains("## Skills")
            && handed_off.contains("- formatter: formats output")
            && handed_off.contains(&format!("file: {}", library_path.display())),
        "enabled skills ride as index cards with their library file path"
    );
    assert!(
        !handed_off.contains("as a table"),
        "the skill's content enters only when the CLI reads the file itself"
    );
    assert!(
        !handed_off.contains("deadline") && !handed_off.contains("censor"),
        "disabled skills never reach the handoff"
    );
    assert!(
        handed_off.ends_with("Fix the failing test."),
        "the user's message stays last, after the skills block"
    );
}

#[tokio::test]
async fn missing_binary_returns_a_structured_error() {
    let mut adapter = MissingAdapter;
    let error = AgentRunner::run(
        &mut adapter,
        &scratch_dir(),
        "anything",
        AgentAccess::Full,
        None,
        &[],
        &AbortFlag::new(),
        &StdinHandle::default(),
        |_event| {},
    )
    .await
    .expect_err("a missing binary must fail the run");

    match &error {
        AgentError::MissingBinary {
            binary,
            label,
            install_hint,
        } => {
            assert_eq!(binary, "klepai-nonexistent-cli-for-tests");
            assert_eq!(*label, "Missing CLI");
            assert_eq!(*install_hint, "imagine install instructions here");
            // The message itself carries the guidance for the UI error box.
            let message = error.to_string();
            assert!(message.contains("Missing CLI"), "{message}");
            assert!(message.contains("imagine install instructions"), "{message}");
        }
        other => panic!("expected MissingBinary, got {other:?}"),
    }
}

#[test]
fn cli_model_detection_lists_real_models() {
    use klepai_lib::commands::cli_models_in_home;
    // A seeded fake home: the scan must recognize the CLIs' real config and
    // history shapes (settings.json env keys, config.toml model lines,
    // history/rollout "model":"slug" JSON). The developer's real home is not
    // a fixture, and a clean CI runner has no ~/.codex state at all.
    let dir = std::env::temp_dir().join(format!(
        "klepai-cli-models-{}",
        std::process::id()
    ));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(dir.join(".claude")).expect("claude dir should create");
    std::fs::create_dir_all(dir.join(".codex/sessions/2026/10")).expect("codex dirs should create");
    std::fs::write(
        dir.join(".claude/settings.json"),
        r#"{"env":{"ANTHROPIC_MODEL":"m-opus","ANTHROPIC_DEFAULT_SONNET_MODEL":"m-sonnet","OTHER_KEY":"not-a-model"}}"#,
    )
    .expect("settings fixture should write");
    std::fs::write(
        dir.join(".codex/config.toml"),
        "model = \"gpt-5.6-terra\"\n\n[profiles.fast]\nmodel = \"gpt-5.6-luna\"\n",
    )
    .expect("config fixture should write");
    std::fs::write(
        dir.join(".codex/history.jsonl"),
        "{\"model\":\"gpt-5.6-mars\"}\n{\"model_key\":\"gpt-not\"}\n",
    )
    .expect("history fixture should write");
    std::fs::write(
        dir.join(".codex/sessions/2026/10/rollout.jsonl"),
        "{\"payload\":{\"model\":\"gpt-5.6-venus\"}}\n",
    )
    .expect("rollout fixture should write");

    let claude = cli_models_in_home(AgentKind::ClaudeCode, &dir);
    assert!(claude.contains(&"default".to_string()));
    assert!(
        claude.contains(&"m-opus".to_string()) && claude.contains(&"m-sonnet".to_string()),
        "settings env models must be detected: {claude:?}"
    );
    assert!(
        !claude.contains(&"not-a-model".to_string()),
        "non-model env keys must be ignored: {claude:?}"
    );

    let codex = cli_models_in_home(AgentKind::Codex, &dir);
    for expected in ["gpt-5.6-terra", "gpt-5.6-luna", "gpt-5.6-mars", "gpt-5.6-venus"] {
        assert!(
            codex.contains(&expected.to_string()),
            "{expected} must be detected: {codex:?}"
        );
    }
    assert!(
        !codex.contains(&"gpt-not".to_string()),
        "near-miss keys must not leak values: {codex:?}"
    );
}

#[test]
fn control_requests_parse_into_permission_events() {
    // Real wire shape, recorded from claude 2.1.303 with
    // --permission-prompt-tool stdio (issue #28).
    let mut adapter = adapter_for(AgentKind::ClaudeCode);
    let line = r#"{"type":"control_request","request_id":"62c35e8a-75d2","request":{"subtype":"can_use_tool","tool_name":"Write","display_name":"Write","input":{"file_path":"/tmp/probe.txt","content":"hello"},"description":"probe.txt","permission_suggestions":[{"type":"setMode","mode":"acceptEdits","destination":"session"}],"tool_use_id":"call_bad3fe3b"}}"#;
    let events = adapter.parse_line(line);
    match events.as_slice() {
        [AgentEvent::PermissionRequest {
            request_id,
            tool_name,
            input_json,
        }] => {
            assert_eq!(request_id, "62c35e8a-75d2");
            assert_eq!(tool_name, "Write");
            let input: serde_json::Value =
                serde_json::from_str(input_json).expect("input stays compact JSON");
            assert_eq!(input["file_path"], "/tmp/probe.txt");
        }
        other => panic!("expected one PermissionRequest, got {other:?}"),
    }

    // Other control subtypes (hooks etc.) are not Klepai's to answer.
    let other_control = r#"{"type":"control_request","request_id":"x","request":{"subtype":"hook_callback"}}"#;
    assert!(adapter.parse_line(other_control).is_empty());
    // Garbage never panics.
    assert!(adapter.parse_line("not json").is_empty());
}

#[test]
fn tools_hint_rides_only_on_claude_code_prompts() {
    // The 2.1.306 deferred-tools harness makes weaker models conclude the
    // core tools are missing (they are never in ToolSearch's index), so the
    // hint rides on every Claude Code prompt (issue #32 HITL regression).
    use klepai_lib::commands::with_tools_hint;
    let base = String::from("create a.txt with hello");
    let claude = with_tools_hint(AgentKind::ClaudeCode, base.clone());
    assert!(claude.contains(&base), "prompt content survives");
    assert!(claude.contains("ToolSearch"), "the hint names the trap");
    assert_eq!(
        with_tools_hint(AgentKind::Codex, base),
        "create a.txt with hello",
        "codex has no ToolSearch — its prompts are untouched"
    );
}

#[test]
fn bash_ask_settings_force_every_command_through_the_ask() {
    // The CLI's built-in safe-list runs read-only commands (`git status`,
    // `ls`, …) without asking, silently bypassing Klepai's gate. The spawn
    // carries an `ask` rule so every Bash reaches the can_use_tool ask,
    // where Klepai's own rules decide (issue #32 HITL regression).
    use klepai_lib::agent::BASH_ASK_SETTINGS;
    let settings: serde_json::Value =
        serde_json::from_str(BASH_ASK_SETTINGS).expect("valid settings JSON");
    assert_eq!(
        settings["permissions"]["ask"],
        serde_json::json!(["Bash"]),
        "every Bash command asks, Klepai's rules then auto-answer"
    );
}

// ---- Spawn argv: the Unrestricted access (issue #62) --------------------------
//
// These tests inspect the argv the adapters BUILD — no process is spawned —
// so they run on every platform. Assumptions they encode:
// - Unrestricted spawns each CLI with its documented full-bypass flag and
//   no interactive permission surface at all (no `--permission-mode`, no
//   `--permission-prompt-tool`, no Bash-ask `--settings` for Claude; no
//   `--sandbox` for Codex — zero asks, zero sandbox). The prompt rides in
//   argv and Claude's stdin stays closed (no control channel to answer
//   asks through).
// - Agent-mode spawns are unchanged: Claude keeps the full ask surface
//   (`--permission-mode default` + `--permission-prompt-tool stdio` + the
//   Bash-ask settings JSON on stdin intro) and Codex keeps its
//   workspace-write sandbox. ReadOnly keeps `plan` / read-only.
// - Unrestricted carries Full-access semantics everywhere else: it counts
//   as a write-granting access, so collision registry and folder resolution
//   treat it exactly like Agent (asserted through `grants_writes`; the
//   folder/collision behavior is covered in tests/collision.rs).

fn argv(command: &tokio::process::Command) -> Vec<String> {
    command
        .as_std()
        .get_args()
        .map(|arg| arg.to_string_lossy().into_owned())
        .collect()
}

fn has(args: &[String], flag: &str) -> bool {
    args.iter().any(|arg| arg == flag)
}

#[test]
fn unrestricted_claude_spawns_with_the_bypass_flag_and_no_ask_surface() {
    let command = adapter_for(AgentKind::ClaudeCode).build_command(
        Path::new("."),
        "fix the failing test",
        AgentAccess::Unrestricted,
        None,
        &[],
    );
    let args = argv(&command);
    // The documented full-bypass flag (verified against claude 2.1.346).
    assert!(
        has(&args, "--dangerously-skip-permissions"),
        "argv: {args:?}"
    );
    // No interactive permission surface at all.
    for absent in [
        "--permission-mode",
        "--permission-prompt-tool",
        "--settings",
    ] {
        assert!(
            !has(&args, absent),
            "{absent} must be gone in unrestricted: {args:?}"
        );
    }
    // The prompt rides in argv — headless, one shot.
    assert!(
        args.iter().any(|arg| arg == "fix the failing test"),
        "prompt in argv: {args:?}"
    );

    // And stdin stays closed: no stream-json intro, so no channel a
    // permission ask could ever arrive through.
    let stdin = adapter_for(AgentKind::ClaudeCode)
        .initial_stdin(AgentAccess::Unrestricted, "fix the failing test");
    assert!(stdin.is_none(), "unrestricted spawns with stdin closed");
}

#[test]
fn agent_mode_claude_keeps_the_full_ask_surface() {
    let command = adapter_for(AgentKind::ClaudeCode).build_command(
        Path::new("."),
        "fix the failing test",
        AgentAccess::Full,
        None,
        &[],
    );
    let args = argv(&command);
    for present in [
        "--permission-mode",
        "default",
        "--permission-prompt-tool",
        "stdio",
        "--settings",
        klepai_lib::agent::BASH_ASK_SETTINGS,
    ] {
        assert!(has(&args, present), "agent argv unchanged: {args:?}");
    }
    assert!(
        !has(&args, "--dangerously-skip-permissions"),
        "agent mode never bypasses: {args:?}"
    );
    // The prompt travels on the stdin intro, not in argv.
    assert!(
        !args.iter().any(|arg| arg == "fix the failing test"),
        "prompt on stdin: {args:?}"
    );
    let stdin = adapter_for(AgentKind::ClaudeCode)
        .initial_stdin(AgentAccess::Full, "fix the failing test");
    assert!(stdin.is_some(), "agent spawns with the stream-json intro");
}

#[test]
fn unrestricted_codex_bypasses_approvals_and_sandbox() {
    let command = adapter_for(AgentKind::Codex).build_command(
        Path::new("."),
        "fix the failing test",
        AgentAccess::Unrestricted,
        None,
        &[],
    );
    let args = argv(&command);
    // The documented bypass flag (verified against codex-cli 0.177.4) takes
    // approvals AND the sandbox off in one stroke.
    assert!(
        has(&args, "--dangerously-bypass-approvals-and-sandbox"),
        "argv: {args:?}"
    );
    assert!(
        !has(&args, "--sandbox"),
        "the sandbox flag must be gone: {args:?}"
    );
    assert!(
        args.iter().any(|arg| arg == "fix the failing test"),
        "prompt in argv: {args:?}"
    );
    assert!(
        has(&args, "--skip-git-repo-check"),
        "the scratch-folder allowance survives: {args:?}"
    );
}

#[test]
fn agent_and_readonly_codex_keep_their_sandboxes() {
    let full = argv(
        &adapter_for(AgentKind::Codex).build_command(
            Path::new("."),
            "fix the failing test",
            AgentAccess::Full,
            None,
            &[],
        ),
    );
    assert!(
        full.windows(2).any(|pair| pair[0] == "--sandbox" && pair[1] == "workspace-write"),
        "agent keeps the workspace-write sandbox: {full:?}"
    );
    assert!(
        !has(&full, "--dangerously-bypass-approvals-and-sandbox"),
        "agent mode never bypasses: {full:?}"
    );

    let readonly = argv(
        &adapter_for(AgentKind::Codex).build_command(
            Path::new("."),
            "fix the failing test",
            AgentAccess::ReadOnly,
            None,
            &[],
        ),
    );
    assert!(
        readonly.windows(2).any(|pair| pair[0] == "--sandbox" && pair[1] == "read-only"),
        "read-only keeps its sandbox: {readonly:?}"
    );
    assert!(
        !has(&readonly, "--dangerously-bypass-approvals-and-sandbox"),
        "read-only never bypasses: {readonly:?}"
    );
}

#[test]
fn unrestricted_counts_as_a_write_granting_access() {
    // The collision registry and the project-folder resolution gate on this
    // one predicate, so Unrestricted inherits Full-access semantics for
    // free — and ReadOnly stays excluded.
    assert!(AgentAccess::Unrestricted.grants_writes());
    assert!(AgentAccess::Full.grants_writes());
    assert!(!AgentAccess::ReadOnly.grants_writes());
}

// ---- Brainstorm's CLI prompt shape (v0.1.3, issue #70) ------------------------
//
// The prompt assembly for a Brainstorm send to a CLI brain: the bundled
// block (materialized absolute paths) rides through the SAME
// `prompt_with_skills` prepend the user-skills block uses — ahead of the
// transcript, ahead of the `---` separator. Pure prompt shape, no process
// spawned: platform-neutral like the argv tests above. Brainstorm maps to
// Full access (issue #70), so the ask surface is the Agent-mode one
// asserted by `agent_mode_claude_keeps_the_full_ask_surface` — no separate
// argv shape exists to pin.

#[test]
fn the_bundled_block_rides_ahead_of_a_cli_transcript() {
    use klepai_lib::agent::prompt_with_skills;
    use klepai_lib::skills::{bundled_index_block, SkillStore};

    let dir = std::env::temp_dir().join(format!(
        "klepai-agent-tests-{}-brainstorm-prompt",
        std::process::id()
    ));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir).expect("temp dir");
    let skills =
        SkillStore::open(&dir.join("lib")).expect("skill library should open");
    let cards = skills.materialize_bundled().expect("bundled skills materialize");

    let block = bundled_index_block(&cards, true);
    assert!(block.contains("## Brainstorm pipeline"));
    assert!(block.contains("Read tool"), "a CLI brain reads the files itself");
    for card in &cards {
        let path = std::path::Path::new(&card.path);
        assert!(path.is_absolute(), "absolute paths only: {}", card.path);
        assert!(
            block.contains(&card.path),
            "the block lists the materialized path for `{}`",
            card.name
        );
    }

    // The same prepend the user-skills block takes: block, separator,
    // transcript — the pipeline rules land before anything the user asked.
    let prompt = prompt_with_skills("fix the failing test", &block);
    let block_end = prompt.find(&block).expect("the block rides in the prompt");
    let transcript = prompt.find("fix the failing test").expect("transcript intact");
    assert!(
        block_end < transcript,
        "the bundled block comes ahead of the transcript: {prompt}"
    );
    assert!(
        prompt.contains("\n\n---\n\n"),
        "the skills separator stays in place"
    );

    let _ = std::fs::remove_dir_all(&dir);
}
