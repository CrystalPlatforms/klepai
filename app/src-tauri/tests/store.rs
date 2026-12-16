//! Store integration tests.
//!
//! Assumptions these tests encode:
//! - A fresh `Store::open` on a nonexistent path is "first launch": it must
//!   create the file, the four entity tables, and the FTS5 virtual table.
//! - Timestamps are unix seconds; ordering is `updated_at DESC, id DESC`.
//! - Deleting a conversation cascades to its messages (schema property).
//! - Deleting a *server* must never take conversations with it: the link is
//!   nulled (`ON DELETE SET NULL`) and the conversation stays openable.
//! - Auto-title fires only while the title is still the schema default, so it
//!   is set exactly once and never overrides a manual rename.
//! - "Restart" is simulated by dropping the `Store` and reopening the same
//!   file — the app process itself is not spawned.
//! - The variant ring caps at ten (issue #47): the oldest attempt falls off
//!   FIFO, ordinals stay contiguous, aborted attempts count toward the cap.
//!
//! Not covered in this iteration: FTS5 *query* behavior (search ships in a
//! later phase; here we only assert the virtual table exists), concurrency
//! across threads.

use std::path::PathBuf;

use klepai_lib::store::{AgentKind, Store};

/// Unique per-test temp dir; cleared before the run so leftovers never
/// interfere.
fn temp_db(name: &str) -> PathBuf {
    let dir = std::env::temp_dir().join(format!(
        "klepai-tests-{}-{}",
        std::process::id(),
        name
    ));
    let _ = std::fs::remove_dir_all(&dir);
    dir.join("klepai.db")
}

#[test]
fn first_launch_creates_schema_with_entity_tables_and_fts5() {
    let db = temp_db("first-launch");
    let store = Store::open(&db).expect("first launch should create the database");

    let tables = store.table_names().expect("table_names should succeed");
    for expected in [
        "servers",
        "conversations",
        "messages",
        "settings",
        "message_variants", // kept answers of the last reply (issues #43/#45)
        "messages_fts", // FTS5 virtual table created successfully
    ] {
        assert!(
            tables.iter().any(|t| t == expected),
            "expected table `{expected}` after first launch, got: {tables:?}"
        );
    }

    // Reopening the same file is idempotent — no duplicate-schema errors.
    drop(store);
    let reopened = Store::open(&db).expect("second open should not fail");
    assert_eq!(reopened.table_names().unwrap().len(), tables.len());
}

#[test]
fn conversation_create_rename_delete_round_trip() {
    let db = temp_db("crud");
    let store = Store::open(&db).unwrap();

    // Create — one with the schema default title, one named.
    let auto = store.create_conversation(None).unwrap();
    assert_eq!(auto.title, "New conversation");
    let named = store.create_conversation(Some("Linux box chat")).unwrap();
    assert_eq!(named.title, "Linux box chat");

    // List — newest first (created_at ordering via updated_at/id DESC).
    let listed = store.list_conversations().unwrap();
    assert_eq!(listed.len(), 2);
    assert_eq!(listed[0].id, named.id);
    assert_eq!(listed[1].id, auto.id);

    // Rename — visible on the next read, ordering moves it to the top.
    store.rename_conversation(auto.id, "Renamed").unwrap();
    let listed = store.list_conversations().unwrap();
    assert_eq!(listed.len(), 2);
    let renamed = listed.iter().find(|c| c.id == auto.id).unwrap();
    assert_eq!(renamed.title, "Renamed");

    // Delete — the other conversation survives.
    store.delete_conversation(auto.id).unwrap();
    let listed = store.list_conversations().unwrap();
    assert_eq!(listed.len(), 1);
    assert_eq!(listed[0].id, named.id);
    assert_eq!(listed[0].title, "Linux box chat");

    // Boundary: mutating a missing conversation is an error, not a silent no-op.
    assert!(store.rename_conversation(auto.id, "ghost").is_err());
    assert!(store.delete_conversation(auto.id).is_err());
}

#[test]
fn deleting_a_conversation_removes_its_messages() {
    let db = temp_db("cascade");
    let store = Store::open(&db).unwrap();

    let conversation = store.create_conversation(Some("to be deleted")).unwrap();
    store.insert_message(conversation.id, "user", "hello").unwrap();
    store.insert_message(conversation.id, "assistant", "hi there").unwrap();
    assert_eq!(store.message_ids(conversation.id).unwrap().len(), 2);

    store.delete_conversation(conversation.id).unwrap();
    assert!(
        store.message_ids(conversation.id).unwrap().is_empty(),
        "messages must be removed together with their conversation"
    );

    // Boundary: messages cannot dangle on a nonexistent conversation.
    let other = store.create_conversation(None).unwrap();
    assert!(store.insert_message(999_999, "user", "x").is_err());
    assert_eq!(store.message_ids(other.id).unwrap().len(), 0);
}

#[test]
fn data_survives_a_simulated_restart() {
    let db = temp_db("restart");

    // "First app run": create data, then quit (drop the Store).
    let title;
    {
        let store = Store::open(&db).unwrap();
        let conversation = store.create_conversation(Some("persists across runs")).unwrap();
        store
            .insert_message(conversation.id, "user", "remember me")
            .unwrap();
        title = conversation.title;
    } // Store closed here — like quitting the app.

    // "Second app run": everything is still there, with its name.
    let store = Store::open(&db).unwrap();
    let listed = store.list_conversations().unwrap();
    assert_eq!(listed.len(), 1);
    assert_eq!(listed[0].title, title);

    let ids = store.message_ids(listed[0].id).unwrap();
    assert_eq!(ids.len(), 1, "messages must survive a restart too");
}

/// Issues #43/#45: variants, their ordinals and the visible marker are
/// ordinary rows — a quit and reopen must hand the bubble back exactly the
/// ring the user left, shown variant included.
#[test]
fn variants_and_the_visible_marker_survive_a_restart() {
    let db = temp_db("variant-restart");

    // "First app run": generate, regenerate twice, step back to variant 1.
    let conversation_id;
    let variant_ids;
    {
        let store = Store::open(&db).unwrap();
        let conversation = store.create_conversation(None).unwrap();
        conversation_id = conversation.id;
        store.insert_message(conversation.id, "user", "question").unwrap();
        store
            .insert_message(conversation.id, "assistant", "answer one")
            .unwrap();
        let anchor = store.last_message(conversation.id).unwrap().unwrap();
        store.ensure_anchor_variant(&anchor, Some("model-a")).unwrap();
        store
            .append_variant(&anchor, "answer two", None, Some("model-b"), false)
            .unwrap();
        store
            .append_variant(&anchor, "answer three", None, Some("model-b"), false)
            .unwrap();
        let variants = store.list_variants(conversation.id).unwrap();
        store.show_variant(variants[0].id).unwrap();
        variant_ids = store
            .list_variants(conversation.id)
            .unwrap()
            .iter()
            .map(|v| v.id)
            .collect::<Vec<i64>>();
    } // Store closed here — like quitting the app.

    // "Second app run": the ring, its order and the shown variant are back.
    let store = Store::open(&db).unwrap();
    let variants = store.list_variants(conversation_id).unwrap();
    assert_eq!(variants.len(), 3, "the whole ring survives the restart");
    let ids: Vec<i64> = variants.iter().map(|v| v.id).collect();
    assert_eq!(ids, variant_ids, "same rows, same order");
    assert_eq!(variants[0].content, "answer one");
    assert_eq!(variants[1].content, "answer two");
    assert_eq!(variants[2].content, "answer three");
    assert_eq!(variants[0].model_id.as_deref(), Some("model-a"));
    assert_eq!(variants[2].model_id.as_deref(), Some("model-b"));
    let visible: Vec<_> = variants.iter().filter(|v| v.visible).collect();
    assert_eq!(visible.len(), 1, "exactly one shown variant survives");
    assert_eq!(visible[0].id, variant_ids[0]);
    // The anchor still mirrors what was on screen at quit time.
    let anchor = store.last_message(conversation_id).unwrap().unwrap();
    assert_eq!(anchor.content, "answer one");
}

/// Issues #47: the ring caps at ten — creating the next variant beyond the
/// cap drops the oldest, ordinals stay contiguous 1..10 (the readout never
/// exceeds "/10"), and an aborted attempt counts toward the cap like any
/// other kept answer.
#[test]
fn the_variant_ring_caps_at_ten_and_drops_the_oldest() {
    let db = temp_db("variant-fifo-cap");
    let store = Store::open(&db).unwrap();
    let conversation = store.create_conversation(None).unwrap();
    store.insert_message(conversation.id, "user", "question").unwrap();
    store
        .insert_message(conversation.id, "assistant", "answer one")
        .unwrap();
    let anchor = store.last_message(conversation.id).unwrap().unwrap();

    // Twelve attempts land: the original plus eleven retries. The ring
    // holds only the newest ten of them.
    store.ensure_anchor_variant(&anchor, Some("model-a")).unwrap();
    for attempt in 1..=11 {
        store
            .append_variant(&anchor, &format!("retry {attempt}"), None, Some("model-b"), false)
            .unwrap()
            .expect("a complete answer always keeps");
    }
    let variants = store.list_variants(conversation.id).unwrap();
    assert_eq!(variants.len(), 10, "the ring never exceeds ten");
    let ordinals: Vec<i64> = variants.iter().map(|v| v.ordinal).collect();
    assert_eq!(ordinals, (1..=10).collect::<Vec<i64>>(), "ordinals stay contiguous");
    assert_eq!(variants[0].content, "retry 2", "the oldest attempts fell off");
    assert_eq!(variants[9].content, "retry 11", "the newest attempt closes the ring");
    assert!(variants[9].visible);
    let anchor = store.last_message(conversation.id).unwrap().unwrap();
    assert_eq!(anchor.content, "retry 11", "the anchor mirrors the shown variant");

    // A stopped attempt counts toward the cap like any other: appending it
    // pushes the next oldest attempt off the ring.
    store
        .append_variant(&anchor, "partial ans", None, Some("model-c"), true)
        .unwrap()
        .expect("a non-empty abort is evidence, not garbage");
    let variants = store.list_variants(conversation.id).unwrap();
    assert_eq!(variants.len(), 10, "the cap holds for aborted attempts too");
    assert_eq!(variants[0].content, "retry 3", "the aborted append dropped the next oldest");
    assert!(variants[9].aborted);
    assert!(variants[9].visible);
}

// ---- Servers ----------------------------------------------------------------

#[test]
fn server_crud_round_trip() {
    let store = Store::open(&temp_db("server-crud")).unwrap();

    let ollama = store
        .create_server("Linux box", "ollama", "http://192.168.1.10:11434", None)
        .unwrap();
    assert_eq!(ollama.name, "Linux box");
    assert_eq!(ollama.kind, "ollama");
    assert_eq!(ollama.api_key, None);

    let keyed = store
        .create_server(
            "Router relay",
            "openai_compatible",
            "http://192.168.1.20:8080",
            Some("sk-abc"),
        )
        .unwrap();
    assert_eq!(keyed.api_key.as_deref(), Some("sk-abc"));

    let listed = store.list_servers().unwrap();
    assert_eq!(listed.len(), 2);

    // Unknown kinds are rejected by the schema CHECK, not silently stored.
    assert!(store
        .create_server("Broken", "lmstudio", "http://x", None)
        .is_err());

    store
        .update_server(ollama.id, "Renamed box", "ollama", "http://192.168.1.11:11434", None)
        .unwrap();
    let reloaded = store.get_server(ollama.id).unwrap();
    assert_eq!(reloaded.name, "Renamed box");
    assert_eq!(reloaded.base_url, "http://192.168.1.11:11434");

    // Editing clears the key when told to.
    store
        .update_server(keyed.id, keyed.name.as_str(), keyed.kind.as_str(), keyed.base_url.as_str(), None)
        .unwrap();
    assert_eq!(store.get_server(keyed.id).unwrap().api_key, None);

    store.delete_server(ollama.id).unwrap();
    assert!(store.get_server(ollama.id).is_err());
    assert!(store.delete_server(ollama.id).is_err(), "deleting a missing server is an error");
}

#[test]
fn deleting_a_server_keeps_past_conversations_openable() {
    let store = Store::open(&temp_db("server-delete")).unwrap();

    let server = store
        .create_server(" doomed", "ollama", "http://10.0.0.5:11434", None)
        .unwrap();
    let conversation = store.create_conversation(Some("chat with the box")).unwrap();
    store
        .set_conversation_model(conversation.id, Some(server.id), Some("llama3:8b"))
        .unwrap();
    store.insert_message(conversation.id, "user", "hello box").unwrap();

    store.delete_server(server.id).unwrap();

    // The conversation survives with its messages; only the link is gone.
    let reloaded = store.get_conversation(conversation.id).unwrap();
    assert_eq!(reloaded.title, "chat with the box");
    assert_eq!(reloaded.server_id, None, "server link must be cleared, not dangling");
    assert_eq!(store.message_ids(conversation.id).unwrap().len(), 1);
    assert!(store.list_conversations().unwrap().iter().any(|c| c.id == conversation.id));
}

#[test]
fn conversation_model_pinning_round_trip() {
    let store = Store::open(&temp_db("model-pin")).unwrap();

    let conversation = store.create_conversation(None).unwrap();
    assert_eq!(conversation.server_id, None);
    assert_eq!(conversation.model_id, None);

    let server = store
        .create_server("box", "ollama", "http://10.0.0.5:11434", None)
        .unwrap();
    store
        .set_conversation_model(conversation.id, Some(server.id), Some("qwen2.5:7b"))
        .unwrap();
    let pinned = store.get_conversation(conversation.id).unwrap();
    assert_eq!(pinned.server_id, Some(server.id));
    assert_eq!(pinned.model_id.as_deref(), Some("qwen2.5:7b"));

    // Back to defaults: both cleared.
    store.set_conversation_model(conversation.id, None, None).unwrap();
    let cleared = store.get_conversation(conversation.id).unwrap();
    assert_eq!(cleared.server_id, None);
    assert_eq!(cleared.model_id, None);

    // FK: pinning to a nonexistent server is refused.
    assert!(store
        .set_conversation_model(conversation.id, Some(999_999), Some("x"))
        .is_err());
    assert!(store.set_conversation_model(999_999, None, None).is_err());
}

// ---- Natural mode is server-brains-only (issue #42) ----------------------------
//
// Issue #42: even read-only Natural gives a CLI brain computer access (it
// reads the whole home directory), so a conversation whose brain is Claude
// Code or Codex must never sit in Natural mode. The store is the single
// chokepoint both UI toggles go through.

#[test]
fn natural_mode_is_refused_for_cli_brains() {
    let store = Store::open(&temp_db("natural-cli")).unwrap();

    // An agent pick itself always lands in agent mode.
    let conversation = store.create_conversation(None).unwrap();
    store
        .set_conversation_agent(conversation.id, Some(AgentKind::ClaudeCode), "/tmp/proj")
        .unwrap();
    assert_eq!(store.get_conversation(conversation.id).unwrap().mode, "agent");

    // Switching that conversation back to Natural is refused…
    let refused = store.set_conversation_mode(conversation.id, "natural");
    assert!(refused.is_err(), "natural must be refused for a CLI brain");
    // …and a refused switch leaves the mode untouched.
    assert_eq!(
        store.get_conversation(conversation.id).unwrap().mode,
        "agent",
        "a refused switch leaves the mode untouched"
    );

    // Same refusal with the other CLI brain.
    store
        .set_conversation_brain(conversation.id, Some(AgentKind::Codex))
        .unwrap();
    assert!(store
        .set_conversation_mode(conversation.id, "natural")
        .is_err());

    // A server brain keeps both modes — Natural remains available there.
    let plain = store.create_conversation(None).unwrap();
    store.set_conversation_mode(plain.id, "agent").unwrap();
    store.set_conversation_mode(plain.id, "natural").unwrap();
    assert_eq!(store.get_conversation(plain.id).unwrap().mode, "natural");
}

#[test]
fn switching_the_brain_to_a_cli_leaves_natural_mode() {
    let store = Store::open(&temp_db("brain-flip")).unwrap();

    // A server-brain conversation sitting in Natural mode…
    let conversation = store.create_conversation(None).unwrap();
    assert_eq!(store.get_conversation(conversation.id).unwrap().mode, "natural");

    // …picking a CLI brain lands it in agent mode in the same write —
    // no natural+CLI state ever exists (issue #42).
    store
        .set_conversation_brain(conversation.id, Some(AgentKind::ClaudeCode))
        .unwrap();
    let switched = store.get_conversation(conversation.id).unwrap();
    assert_eq!(switched.agent_kind.as_deref(), Some("claude_code"));
    assert_eq!(switched.mode, "agent");

    // Back to a server brain: agent mode is simply kept — the user never
    // asked to leave it.
    store.set_conversation_brain(conversation.id, None).unwrap();
    let back = store.get_conversation(conversation.id).unwrap();
    assert_eq!(back.agent_kind, None);
    assert_eq!(back.mode, "agent");
}

#[test]
fn reopening_normalizes_legacy_natural_cli_rows() {
    let db = temp_db("legacy-natural");
    let store = Store::open(&db).unwrap();
    let conversation = store.create_conversation(None).unwrap();
    drop(store);

    // Simulate a database from before issue #42: a CLI brain parked in
    // Natural mode. Direct SQL — no store method produces this state.
    {
        let conn = rusqlite::Connection::open(&db).unwrap();
        conn.execute(
            "UPDATE conversations SET agent_kind = 'codex', mode = 'natural' WHERE id = ?1",
            [conversation.id],
        )
        .unwrap();
    }

    // Reopening (a launch) normalizes it to agent mode — the CLI brain
    // never returns to Natural.
    let reopened = Store::open(&db).unwrap();
    let fixed = reopened.get_conversation(conversation.id).unwrap();
    assert_eq!(fixed.agent_kind.as_deref(), Some("codex"));
    assert_eq!(fixed.mode, "agent");
}

// ---- Auto-title ----------------------------------------------------------------

#[test]
fn autotitle_sets_once_and_respects_manual_rename() {
    let store = Store::open(&temp_db("autotitle")).unwrap();

    let conversation = store.create_conversation(None).unwrap();
    assert_eq!(conversation.title, "New conversation");

    let changed = store
        .maybe_autotitle(conversation.id, "Explain how async runtimes schedule tasks in Rust please")
        .unwrap();
    assert!(changed, "first message must set the title");
    let titled = store.get_conversation(conversation.id).unwrap();
    assert!(titled.title.starts_with("Explain how async"));
    assert!(titled.title.ends_with('…'), "long titles truncate with an ellipsis");
    assert!(titled.title.chars().count() <= 48, "title must stay short");

    // A later message must not re-title.
    let changed = store
        .maybe_autotitle(conversation.id, "completely different topic")
        .unwrap();
    assert!(!changed);
    assert_eq!(
        store.get_conversation(conversation.id).unwrap().title,
        titled.title,
        "title is set exactly once"
    );

    // …and a manual rename wins over any later auto-title attempt.
    store.rename_conversation(conversation.id, "My own name").unwrap();
    store
        .maybe_autotitle(conversation.id, "another attempt")
        .unwrap();
    assert_eq!(store.get_conversation(conversation.id).unwrap().title, "My own name");

    // A short first line is used verbatim.
    let other = store.create_conversation(None).unwrap();
    store.maybe_autotitle(other.id, "quick question\nwith a second line").unwrap();
    assert_eq!(store.get_conversation(other.id).unwrap().title, "quick question");
}

// ---- Message payload round-trip --------------------------------------------------

#[test]
fn messages_round_trip_with_thinking_and_images() {
    let store = Store::open(&temp_db("message-full")).unwrap();

    let conversation = store.create_conversation(None).unwrap();
    let images = vec![
        "data:image/png;base64,QUJDREVG".to_string(),
        "data:image/jpeg;base64,MTIzNDU2".to_string(),
    ];
    let message = store
        .insert_message_full(
            conversation.id,
            "assistant",
            "Here is what I see.",
            Some("The user attached two images; I looked at both."),
            &images,
            None,
        )
        .unwrap();

    assert_eq!(message.images, images, "images must round-trip unchanged");

    let loaded = store.list_messages(conversation.id).unwrap();
    assert_eq!(loaded.len(), 1);
    let loaded = &loaded[0];
    assert_eq!(loaded.id, message.id);
    assert_eq!(loaded.role, "assistant");
    assert_eq!(loaded.content, "Here is what I see.");
    assert_eq!(
        loaded.thinking.as_deref(),
        Some("The user attached two images; I looked at both."),
        "thinking must round-trip"
    );
    assert_eq!(loaded.images, images, "images must round-trip unchanged");

    // Partial content (an aborted stream) persists like any other message.
    let partial = store
        .insert_message_full(conversation.id, "assistant", "partial answ", None, &[], None)
        .unwrap();
    let loaded = store.list_messages(conversation.id).unwrap();
    assert_eq!(loaded.len(), 2);
    assert_eq!(loaded[1].content, "partial answ");
    assert_eq!(loaded[1].thinking, None);
    assert!(loaded[1].images.is_empty());
    assert_eq!(loaded[1].id, partial.id);
}

// ---- Settings ---------------------------------------------------------------------

#[test]
fn settings_defaults_round_trip() {
    let store = Store::open(&temp_db("settings")).unwrap();

    // Never configured: defaults are empty, not an error.
    let settings = store.get_settings().unwrap();
    assert_eq!(settings.default_server_id, None);
    assert_eq!(settings.default_model_id, None);

    let server = store
        .create_server("box", "ollama", "http://10.0.0.5:11434", None)
        .unwrap();
    store
        .set_default_model(Some(server.id), Some("llama3:8b"))
        .unwrap();
    let settings = store.get_settings().unwrap();
    assert_eq!(settings.default_server_id, Some(server.id));
    assert_eq!(settings.default_model_id.as_deref(), Some("llama3:8b"));

    // Overwrite, then clear — the single row is upserted, never duplicated.
    store.set_default_model(Some(server.id), Some("qwen2.5:7b")).unwrap();
    assert_eq!(
        store.get_settings().unwrap().default_model_id.as_deref(),
        Some("qwen2.5:7b")
    );
    store.set_default_model(None, None).unwrap();
    let settings = store.get_settings().unwrap();
    assert_eq!(settings.default_server_id, None);
    assert_eq!(settings.default_model_id, None);
}

// ---- Unrestricted mode + CHECK migration (v0.1.2, issue #60) -------------------
//
// Assumptions these tests encode:
// - `unrestricted` is a third conversation mode beside `natural` and
//   `agent`: fresh databases store it, unknown strings still fail with the
//   unknown-mode error, and the Natural ban for CLI brains (issue #42)
//   holds — only `natural` is refused there, `unrestricted` stays valid.
// - A database created under the pre-v0.1.2 schema (the mode CHECK still
//   says `('natural', 'agent')`) opens without error: the conversations
//   table is rebuilt in place, rows and their values survive, messages keep
//   pointing at the same conversation ids, and the cascade still deletes
//   with the conversation. The rebuild is decided from the live schema, so
//   reopening the migrated file never touches it again.
// - Forking inherits the mode through the existing INSERT..SELECT.

/// The servers + conversations tables exactly as v0.1.1 created them — the
/// fixture the migration must upgrade in place. Only the mode CHECK differs
/// from the current schema (servers rides along because the FK in the
/// conversations DDL needs its parent table to exist).
const PRE_V012_CONVERSATIONS_DDL: &str = "
    CREATE TABLE IF NOT EXISTS servers (
        id        INTEGER PRIMARY KEY,
        name      TEXT NOT NULL,
        kind      TEXT NOT NULL CHECK (kind IN ('ollama', 'openai_compatible')),
        base_url  TEXT NOT NULL,
        api_key   TEXT,
        created_at INTEGER NOT NULL DEFAULT (unixepoch())
    );

    CREATE TABLE IF NOT EXISTS conversations (
        id            INTEGER PRIMARY KEY,
        title         TEXT NOT NULL DEFAULT 'New conversation',
        server_id     INTEGER REFERENCES servers(id) ON DELETE SET NULL,
        model_id      TEXT,
        mode          TEXT NOT NULL DEFAULT 'natural' CHECK (mode IN ('natural', 'agent')),
        agent_kind    TEXT CHECK (agent_kind IN ('claude_code', 'codex')),
        project_path  TEXT,
        system_prompt TEXT,
        temperature   REAL,
        context_len   INTEGER,
        thinking      INTEGER NOT NULL DEFAULT 0,
        created_at    INTEGER NOT NULL DEFAULT (unixepoch()),
        updated_at    INTEGER NOT NULL DEFAULT (unixepoch())
    );

    CREATE TABLE IF NOT EXISTS messages (
        id              INTEGER PRIMARY KEY,
        conversation_id INTEGER NOT NULL REFERENCES conversations(id) ON DELETE CASCADE,
        role            TEXT NOT NULL CHECK (role IN ('system', 'user', 'assistant', 'tool')),
        content         TEXT NOT NULL,
        thinking        TEXT,
        images          TEXT NOT NULL DEFAULT '[]',
        skill_name      TEXT,
        created_at      INTEGER NOT NULL DEFAULT (unixepoch())
    );
";

#[test]
fn fresh_store_accepts_the_unrestricted_mode_across_a_restart() {
    let db = temp_db("unrestricted-fresh");
    let conversation_id;
    {
        let store = Store::open(&db).unwrap();
        let conversation = store.create_conversation(None).unwrap();
        assert_eq!(
            conversation.mode, "natural",
            "new conversations still start natural"
        );
        store
            .set_conversation_mode(conversation.id, "unrestricted")
            .unwrap();
        assert_eq!(
            store.get_conversation(conversation.id).unwrap().mode,
            "unrestricted"
        );
        conversation_id = conversation.id;
    } // Store closed here — like quitting the app.

    // The mode survives the restart.
    let store = Store::open(&db).unwrap();
    assert_eq!(
        store.get_conversation(conversation_id).unwrap().mode,
        "unrestricted"
    );
}

#[test]
fn a_pre_v012_database_migrates_in_place_and_accepts_unrestricted() {
    let db = temp_db("pre-v012-migration");

    // "An install that last ran v0.1.1": the conversations table still
    // carries the two-value CHECK, with real rows and a message behind it.
    {
        // The store creates its folder on open; a raw connection does not.
        std::fs::create_dir_all(db.parent().unwrap()).unwrap();
        let conn = rusqlite::Connection::open(&db).unwrap();
        conn.execute_batch(PRE_V012_CONVERSATIONS_DDL)
            .expect("the old table should create");
        conn.execute(
            "INSERT INTO conversations (id, title, mode) VALUES (1, 'plain chat', 'natural')",
            [],
        )
        .unwrap();
        conn.execute(
            "INSERT INTO conversations (id, title, mode, agent_kind, project_path)
             VALUES (2, 'agent run', 'agent', 'claude_code', '/tmp/proj')",
            [],
        )
        .unwrap();
        conn.execute(
            "INSERT INTO messages (conversation_id, role, content)
             VALUES (1, 'user', 'written before the migration')",
            [],
        )
        .unwrap();
        // Sanity: the old CHECK really refuses the new value — otherwise
        // this fixture proves nothing.
        assert!(
            conn.execute(
                "UPDATE conversations SET mode = 'unrestricted' WHERE id = 1",
                []
            )
            .is_err(),
            "the pre-v0.1.2 CHECK must reject `unrestricted`"
        );
    }

    // Opening the file migrates it — no error, no data loss.
    let store = Store::open(&db).expect("opening a pre-v0.1.2 database must not fail");

    // Pre-existing rows keep their natural/agent values through the rebuild.
    let natural = store.get_conversation(1).unwrap();
    assert_eq!(natural.mode, "natural");
    assert_eq!(natural.title, "plain chat");
    let agent = store.get_conversation(2).unwrap();
    assert_eq!(agent.mode, "agent");
    assert_eq!(agent.agent_kind.as_deref(), Some("claude_code"));
    assert_eq!(agent.project_path.as_deref(), Some("/tmp/proj"));

    // The messages' FK references resolve to the renamed table: the old
    // message is still attached to its conversation.
    let messages = store.list_messages(1).unwrap();
    assert_eq!(messages.len(), 1);
    assert_eq!(messages[0].content, "written before the migration");

    // The migrated table accepts the new value through the store.
    store.set_conversation_mode(1, "unrestricted").unwrap();
    assert_eq!(store.get_conversation(1).unwrap().mode, "unrestricted");

    // Normal store paths keep working on the rebuilt table: a new message
    // lands, and deleting a conversation still cascades to its messages.
    store.insert_message(1, "assistant", "written after the migration").unwrap();
    assert_eq!(store.message_ids(1).unwrap().len(), 2);
    store.delete_conversation(2).unwrap();
    assert!(store.message_ids(2).unwrap().is_empty());

    // Reopening the migrated file is a no-op (the decision reads the live
    // schema): the mode still reads back, nothing re-migrates or errors.
    drop(store);
    let reopened = Store::open(&db).unwrap();
    assert_eq!(
        reopened.get_conversation(1).unwrap().mode,
        "unrestricted"
    );
}

#[test]
fn refusals_hold_for_the_new_mode_too() {
    let store = Store::open(&temp_db("unrestricted-refusals")).unwrap();

    let conversation = store.create_conversation(None).unwrap();
    store
        .set_conversation_agent(conversation.id, Some(AgentKind::ClaudeCode), "/tmp/proj")
        .unwrap();

    // Unrestricted stays valid for a CLI brain — only Natural is banned.
    store
        .set_conversation_mode(conversation.id, "unrestricted")
        .unwrap();
    assert_eq!(
        store.get_conversation(conversation.id).unwrap().mode,
        "unrestricted"
    );
    // …and the Natural ban (issue #42) keeps its error shape.
    assert!(matches!(
        store.set_conversation_mode(conversation.id, "natural"),
        Err(klepai_lib::store::StoreError::NaturalUnavailable)
    ));

    // Unknown strings still fail with the unknown-mode error.
    assert!(matches!(
        store.set_conversation_mode(conversation.id, "gibberish"),
        Err(klepai_lib::store::StoreError::UnknownKind(_))
    ));
    assert_eq!(
        store.get_conversation(conversation.id).unwrap().mode,
        "unrestricted",
        "a refused switch leaves the mode untouched"
    );
}

#[test]
fn fork_inherits_the_unrestricted_mode() {
    let store = Store::open(&temp_db("unrestricted-fork")).unwrap();

    let conversation = store.create_conversation(None).unwrap();
    store
        .set_conversation_mode(conversation.id, "unrestricted")
        .unwrap();
    let start = store
        .insert_message(conversation.id, "user", "fork me")
        .unwrap();

    // The fork carries the mode through the existing INSERT..SELECT —
    // forking an unrestricted conversation keeps it unrestricted.
    let fork = store.fork_conversation(conversation.id, start).unwrap();
    assert_eq!(fork.mode, "unrestricted");
}

// ---- Brainstorm mode + the phase column (v0.1.3, issues #68/#71) ---------------
//
// Assumptions these tests encode:
// - `brainstorm` is a fourth conversation mode beside natural/agent/
//   unrestricted: fresh databases store it for BOTH brain classes (it
//   extends Agent — the Natural ban for CLI brains is untouched), the
//   pipeline's phase column reads NULL until the pipeline starts, and mode
//   and column survive the close/reopen cycle. New conversations still
//   start natural.
// - A database from the v0.1.2 era — the mode CHECK already accepts
//   `unrestricted`, but no `brainstorm_phase` column exists yet, exactly
//   the shape the v0.1.2 rebuild leaves behind — opens without error: the
//   column is added BEFORE the CHECK rebuild in one open, rows keep their
//   values and gain a NULL phase, and the column survives the rebuild that
//   follows the ALTER. This is the migration-order case the plan pins.
// - `set_brainstorm_phase` validates the six phase names, `None` clears,
//   the phase survives a restart, rides along through mode switches
//   (brainstorm → agent → brainstorm), and reaches the list the UI reads.
// - Forking inherits the mode AND the running phase.

/// The conversations table exactly as the v0.1.2 rebuild (issue #60) left
/// it: the CHECK accepts `unrestricted`, no `brainstorm_phase` column. The
/// fixture the v0.1.3 migration must upgrade in place.
const V012_CONVERSATIONS_DDL: &str = "
    CREATE TABLE IF NOT EXISTS servers (
        id        INTEGER PRIMARY KEY,
        name      TEXT NOT NULL,
        kind      TEXT NOT NULL CHECK (kind IN ('ollama', 'openai_compatible')),
        base_url  TEXT NOT NULL,
        api_key   TEXT,
        created_at INTEGER NOT NULL DEFAULT (unixepoch())
    );

    CREATE TABLE IF NOT EXISTS conversations (
        id            INTEGER PRIMARY KEY,
        title         TEXT NOT NULL DEFAULT 'New conversation',
        server_id     INTEGER REFERENCES servers(id) ON DELETE SET NULL,
        model_id      TEXT,
        mode          TEXT NOT NULL DEFAULT 'natural'
                      CHECK (mode IN ('natural', 'agent', 'unrestricted')),
        agent_kind    TEXT CHECK (agent_kind IN ('claude_code', 'codex')),
        project_path  TEXT,
        system_prompt TEXT,
        temperature   REAL,
        context_len   INTEGER,
        thinking      INTEGER NOT NULL DEFAULT 0,
        created_at    INTEGER NOT NULL DEFAULT (unixepoch()),
        updated_at    INTEGER NOT NULL DEFAULT (unixepoch())
    );

    CREATE TABLE IF NOT EXISTS messages (
        id              INTEGER PRIMARY KEY,
        conversation_id INTEGER NOT NULL REFERENCES conversations(id) ON DELETE CASCADE,
        role            TEXT NOT NULL CHECK (role IN ('system', 'user', 'assistant', 'tool')),
        content         TEXT NOT NULL,
        thinking        TEXT,
        images          TEXT NOT NULL DEFAULT '[]',
        skill_name      TEXT,
        created_at      INTEGER NOT NULL DEFAULT (unixepoch())
    );
";

#[test]
fn fresh_store_accepts_the_brainstorm_mode_across_a_restart() {
    let db = temp_db("brainstorm-fresh");
    let server_id;
    let cli_id;
    {
        let store = Store::open(&db).unwrap();

        // New conversations still start natural with a NULL phase.
        let fresh = store.create_conversation(None).unwrap();
        assert_eq!(fresh.mode, "natural");
        assert_eq!(fresh.brainstorm_phase, None);

        // A server-brain conversation takes the new mode and keeps it.
        store.set_conversation_mode(fresh.id, "brainstorm").unwrap();
        let switched = store.get_conversation(fresh.id).unwrap();
        assert_eq!(switched.mode, "brainstorm");
        assert_eq!(switched.brainstorm_phase, None, "no pipeline yet — NULL");

        // Brainstorm extends Agent: a CLI brain takes it too — the
        // Natural-for-CLI ban does not extend to the fourth mode.
        let cli = store.create_conversation(Some("cli brainstorm")).unwrap();
        store
            .set_conversation_agent(cli.id, Some(AgentKind::ClaudeCode), "/tmp/proj")
            .unwrap();
        store.set_conversation_mode(cli.id, "brainstorm").unwrap();
        server_id = fresh.id;
        cli_id = cli.id;
    } // Store closed here — like quitting the app.

    // Both survive the restart, phase still NULL.
    let store = Store::open(&db).unwrap();
    let server = store.get_conversation(server_id).unwrap();
    assert_eq!(server.mode, "brainstorm");
    assert_eq!(server.brainstorm_phase, None);
    let cli = store.get_conversation(cli_id).unwrap();
    assert_eq!(cli.mode, "brainstorm");
    assert_eq!(cli.brainstorm_phase, None);
}

#[test]
fn a_v012_database_migrates_in_place_and_gains_the_phase_column() {
    let db = temp_db("v012-migration-order");

    // "An install that last ran v0.1.2": the mode CHECK already accepts
    // `unrestricted`, no phase column exists, with real rows behind it —
    // including one sitting in the mode v0.1.2 itself introduced.
    {
        std::fs::create_dir_all(db.parent().unwrap()).unwrap();
        let conn = rusqlite::Connection::open(&db).unwrap();
        conn.execute_batch(V012_CONVERSATIONS_DDL)
            .expect("the v0.1.2 table should create");
        conn.execute(
            "INSERT INTO conversations (id, title, mode) VALUES (1, 'plain chat', 'natural')",
            [],
        )
        .unwrap();
        conn.execute(
            "INSERT INTO conversations (id, title, mode, agent_kind, project_path)
             VALUES (2, 'agent run', 'agent', 'codex', '/tmp/proj')",
            [],
        )
        .unwrap();
        conn.execute(
            "INSERT INTO conversations (id, title, mode) VALUES (3, 'gate-less run', 'unrestricted')",
            [],
        )
        .unwrap();
        conn.execute(
            "INSERT INTO messages (conversation_id, role, content)
             VALUES (1, 'user', 'written before the migration')",
            [],
        )
        .unwrap();
        // Sanity: the fixture really is the v0.1.2 shape — no phase column.
        let columns: Vec<String> = {
            let mut stmt = conn
                .prepare("SELECT name FROM pragma_table_info('conversations')")
                .unwrap();
            let rows = stmt.query_map([], |row| row.get::<_, String>(0)).unwrap();
            rows.collect::<std::result::Result<Vec<_>, _>>().unwrap()
        };
        assert!(
            !columns.iter().any(|name| name == "brainstorm_phase"),
            "fixture must lack the phase column: {columns:?}"
        );
        // Sanity: the v0.1.2 CHECK really refuses `brainstorm`.
        assert!(
            conn.execute("UPDATE conversations SET mode = 'brainstorm' WHERE id = 1", [])
                .is_err(),
            "the v0.1.2 CHECK must reject `brainstorm`"
        );
    }

    // Opening the file migrates it — ALTER adds the column, the CHECK
    // rebuild follows and must carry the new column through (the
    // migration-order hazard: rebuild first would lose it, or the rebuild's
    // SELECT would fail on a column it does not know).
    let store = Store::open(&db).expect("opening a v0.1.2 database must not fail");

    // Every pre-existing row survives with its value and a NULL phase.
    for (id, mode) in [(1, "natural"), (2, "agent"), (3, "unrestricted")] {
        let row = store.get_conversation(id).unwrap();
        assert_eq!(row.mode, mode, "row {id} keeps its mode");
        assert_eq!(row.brainstorm_phase, None, "row {id} gains a NULL phase");
    }
    let messages = store.list_messages(1).unwrap();
    assert_eq!(messages.len(), 1);
    assert_eq!(messages[0].content, "written before the migration");

    // The migrated table accepts the new mode AND stores the phase.
    store.set_conversation_mode(1, "brainstorm").unwrap();
    store.set_brainstorm_phase(1, Some("carve")).unwrap();

    // Reopening the migrated file is a no-op: the phase (written after the
    // rebuild) survives, nothing re-migrates or errors.
    drop(store);
    let reopened = Store::open(&db).unwrap();
    let migrated = reopened.get_conversation(1).unwrap();
    assert_eq!(migrated.mode, "brainstorm");
    assert_eq!(migrated.brainstorm_phase.as_deref(), Some("carve"));
}

#[test]
fn set_brainstorm_phase_validates_and_survives_restart_and_mode_switches() {
    let db = temp_db("phase-validation");
    let conversation_id;
    {
        let store = Store::open(&db).unwrap();
        let conversation = store.create_conversation(None).unwrap();
        conversation_id = conversation.id;

        // Exactly the six phase names are accepted.
        for phase in ["ask", "blueprint", "carve", "dispatch", "tdd", "ship"] {
            store.set_brainstorm_phase(conversation.id, Some(phase)).unwrap();
            assert_eq!(
                store.get_conversation(conversation.id).unwrap().brainstorm_phase,
                Some(phase.to_string()),
                "phase `{phase}` stores and reads back"
            );
        }

        // Anything outside the set is rejected — and a refused write leaves
        // the previous value untouched.
        assert!(matches!(
            store.set_brainstorm_phase(conversation.id, Some("nonsense")),
            Err(klepai_lib::store::StoreError::UnknownKind(_))
        ));
        assert_eq!(
            store.get_conversation(conversation.id).unwrap().brainstorm_phase,
            Some("ship".to_string()),
            "a refused phase leaves the stored one untouched"
        );
        // `done` is a marker value, not a stored phase — the store refuses
        // it too; clearing goes through None.
        assert!(store.set_brainstorm_phase(conversation.id, Some("done")).is_err());

        // None clears — the pipeline has not started or has finished.
        store.set_brainstorm_phase(conversation.id, None).unwrap();
        assert_eq!(
            store.get_conversation(conversation.id).unwrap().brainstorm_phase,
            None
        );

        // A missing conversation is an error, not a silent no-op.
        assert!(store.set_brainstorm_phase(999_999, Some("ask")).is_err());

        // The phase rides along through mode switches (source plan Q29):
        // mid-pipeline the user may hop to Agent and back.
        store.set_brainstorm_phase(conversation.id, Some("blueprint")).unwrap();
        store.set_conversation_mode(conversation.id, "agent").unwrap();
        store.set_conversation_mode(conversation.id, "brainstorm").unwrap();
        assert_eq!(
            store.get_conversation(conversation.id).unwrap().brainstorm_phase,
            Some("blueprint".to_string()),
            "switching modes never clears the phase"
        );

        // The UI reads the phase through the ordinary conversation list.
        let listed = store.list_conversations().unwrap();
        let listed_phase = listed
            .iter()
            .find(|c| c.id == conversation.id)
            .unwrap()
            .brainstorm_phase
            .clone();
        assert_eq!(listed_phase, Some("blueprint".to_string()));

        store.set_brainstorm_phase(conversation.id, Some("carve")).unwrap();
    } // Store closed here — like quitting the app.

    // The phase survives the restart — quit mid-Carve, reopen mid-Carve.
    let store = Store::open(&db).unwrap();
    assert_eq!(
        store.get_conversation(conversation_id).unwrap().brainstorm_phase,
        Some("carve".to_string())
    );
}

#[test]
fn fork_inherits_the_brainstorm_mode_and_the_running_phase() {
    let store = Store::open(&temp_db("brainstorm-fork")).unwrap();

    let conversation = store.create_conversation(None).unwrap();
    store.set_conversation_mode(conversation.id, "brainstorm").unwrap();
    store.set_brainstorm_phase(conversation.id, Some("carve")).unwrap();
    let start = store
        .insert_message(conversation.id, "user", "fork me mid-pipeline")
        .unwrap();

    let fork = store.fork_conversation(conversation.id, start).unwrap();
    assert_eq!(fork.mode, "brainstorm", "the fork carries the mode");
    assert_eq!(
        fork.brainstorm_phase.as_deref(),
        Some("carve"),
        "the fork carries the phase"
    );
}
