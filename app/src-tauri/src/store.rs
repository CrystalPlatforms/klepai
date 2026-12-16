//! Store — sole owner of the Klepai SQLite file.
//!
//! Deep module: the frontend never sees SQL. It talks to a narrow interface
//! (conversations CRUD today; messages, search and forks come later) and this
//! module owns schema creation, migrations and every query.

use std::path::Path;

use rusqlite::Connection;
use serde::Serialize;

#[derive(Debug, thiserror::Error)]
pub enum StoreError {
    #[error("sqlite error: {0}")]
    Sqlite(#[from] rusqlite::Error),
    #[error("io error: {0}")]
    Io(#[from] std::io::Error),
    #[error("unknown server kind: {0}")]
    UnknownKind(String),
    /// v0.1.4: MCP server names are unique by validation (no UNIQUE
    /// constraint) — `server__tool` naming depends on it.
    #[error("an MCP server named “{0}” already exists")]
    DuplicateMcpName(String),
    /// Issue #42: Natural mode chats through a server model only. A CLI
    /// brain (Claude Code, Codex) touches the computer even read-only, so
    /// it never sits in Natural mode.
    #[error("natural mode is not available for CLI brains")]
    NaturalUnavailable,
}

pub type Result<T> = std::result::Result<T, StoreError>;

/// Dialect of a model server. Stored as `TEXT` in the schema.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum ServerKind {
    Ollama,
    OpenAiCompatible,
}

impl ServerKind {
    pub fn parse(raw: &str) -> Result<Self> {
        match raw {
            "ollama" => Ok(Self::Ollama),
            "openai_compatible" => Ok(Self::OpenAiCompatible),
            other => Err(StoreError::UnknownKind(other.to_string())),
        }
    }

    pub fn as_str(self) -> &'static str {
        match self {
            Self::Ollama => "ollama",
            Self::OpenAiCompatible => "openai_compatible",
        }
    }
}

/// Which headless coding agent an Agent conversation runs. The enum is
/// designed to grow (Brainstorm/Unrestricted modes come post-Alpha); stored
/// as `TEXT` on the conversation, next to its project folder.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum AgentKind {
    ClaudeCode,
    Codex,
}

impl AgentKind {
    pub fn parse(raw: &str) -> Result<Self> {
        match raw {
            "claude_code" => Ok(Self::ClaudeCode),
            "codex" => Ok(Self::Codex),
            other => Err(StoreError::UnknownKind(other.to_string())),
        }
    }

    pub fn as_str(self) -> &'static str {
        match self {
            Self::ClaudeCode => "claude_code",
            Self::Codex => "codex",
        }
    }

    /// Every agent offered in the UI, in display order.
    pub const ALL: [AgentKind; 2] = [AgentKind::ClaudeCode, AgentKind::Codex];
}

/// A conversation as surfaced to the UI. `server_id`/`model_id` may be unset,
/// in which case chat falls back to the Settings defaults. Agent conversations
/// carry `agent_kind` + `project_path` instead of a model pin. `brainstorm_phase`
/// is the Brainstorm pipeline's current phase (`None` = not started; v0.1.3).
/// `unrestricted` is the per-conversation gate-less switch (v0.1.3): on, it
/// gives every send the old Unrestricted-mode semantics regardless of the
/// selected mode; the modes themselves no longer carry an `unrestricted`
/// value.
#[derive(Debug, Clone, Serialize)]
pub struct Conversation {
    pub id: i64,
    pub title: String,
    pub server_id: Option<i64>,
    pub model_id: Option<String>,
    pub mode: String,
    pub unrestricted: bool,
    pub brainstorm_phase: Option<String>,
    pub agent_kind: Option<String>,
    pub project_path: Option<String>,
    pub system_prompt: Option<String>,
    pub temperature: Option<f64>,
    pub context_len: Option<i64>,
    pub thinking: bool,
    pub created_at: i64,
    pub updated_at: i64,
}

/// A model server configured by the user.
#[derive(Debug, Clone, Serialize)]
pub struct Server {
    pub id: i64,
    pub name: String,
    pub kind: String,
    pub base_url: String,
    pub api_key: Option<String>,
}

/// A user-configured MCP server (v0.1.4): `local` (a command line plus
/// optional `KEY=value` env lines) or `remote` (a URL plus an optional
/// API key / Bearer token). `oauth_*` stay NULL until a Sign-in flow
/// stores tokens. `enabled` gates both the startup connect pass and the
/// advertisement of the server's tools to the model.
#[derive(Debug, Clone, Serialize)]
pub struct McpServer {
    pub id: i64,
    pub name: String,
    pub kind: String,
    pub command: Option<String>,
    pub env_vars: Option<String>,
    pub url: Option<String>,
    pub api_key: Option<String>,
    pub oauth_access: Option<String>,
    pub oauth_refresh: Option<String>,
    pub oauth_expires_at: Option<i64>,
    pub enabled: bool,
    pub created_at: i64,
}

/// Storage shape of an imported skill: `.skill` packages are unzipped
/// folders, markdown skills are single files. Klepai never executes skill
/// scripts — it stores the files and this metadata row.
#[derive(Debug, Clone, Serialize)]
pub struct Skill {
    pub id: i64,
    pub name: String,
    pub description: String,
    pub kind: String,
    pub enabled: bool,
    pub path: String,
    pub size_bytes: i64,
    pub created_at: i64,
}

/// Kind of an imported skill. Stored as `TEXT` in the schema.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum SkillKind {
    Package,
    Markdown,
}

impl SkillKind {
    pub fn parse(raw: &str) -> Result<Self> {
        match raw {
            "package" => Ok(Self::Package),
            "markdown" => Ok(Self::Markdown),
            other => Err(StoreError::UnknownKind(other.to_string())),
        }
    }

    pub fn as_str(self) -> &'static str {
        match self {
            Self::Package => "package",
            Self::Markdown => "markdown",
        }
    }
}

/// One chat message. `images` holds data URLs (`data:image/...;base64,...`),
/// serialized to the JSON column of the same name. `skill_name` records the
/// skill invoked with `/` on a user message — display metadata only (the
/// instructions themselves never enter the stored text).
#[derive(Debug, Clone, Serialize)]
pub struct Message {
    pub id: i64,
    pub conversation_id: i64,
    pub role: String,
    pub content: String,
    pub thinking: Option<String>,
    pub images: Vec<String>,
    pub skill_name: Option<String>,
    pub created_at: i64,
}

/// One kept answer of the conversation's last assistant message (issues
/// #43/#45): regenerating — or stopping mid-generation — files the displaced
/// answer here instead of deleting it. `ordinal` orders the ring, `visible`
/// marks the shown one (exactly one per anchor), `aborted` keeps a stopped
/// attempt as evidence, and `model_id` records the model that produced it.
/// The anchor row's content always mirrors the visible variant, so history
/// assembly stays a flat path (issue #43's context invariant).
#[derive(Debug, Clone, Serialize)]
pub struct MessageVariant {
    pub id: i64,
    pub message_id: i64,
    pub content: String,
    pub thinking: Option<String>,
    pub model_id: Option<String>,
    pub aborted: bool,
    pub ordinal: i64,
    pub visible: bool,
}

/// App-level defaults (single row, id = 1).
#[derive(Debug, Clone, Default, Serialize)]
pub struct Settings {
    pub default_server_id: Option<i64>,
    pub default_model_id: Option<String>,
    pub default_system_prompt: Option<String>,
}

/// One full-text search hit: the message plus the context the UI needs to
/// jump into its conversation.
#[derive(Debug, Clone, Serialize)]
pub struct SearchHit {
    pub message_id: i64,
    pub conversation_id: i64,
    pub conversation_title: String,
    pub role: String,
    pub snippet: String,
    pub created_at: i64,
}

/// What an allowed rule names. `Command` matches a shell command string,
/// `File` a project file path, `Tool` a whole tool by name.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum AllowedKind {
    Command,
    File,
    Tool,
}

impl AllowedKind {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Command => "command",
            Self::File => "file",
            Self::Tool => "tool",
        }
    }

    pub fn parse(raw: &str) -> Result<Self> {
        match raw {
            "command" => Ok(Self::Command),
            "file" => Ok(Self::File),
            "tool" => Ok(Self::Tool),
            other => Err(StoreError::UnknownKind(other.to_string())),
        }
    }
}

/// One standing permission (issue #28). `conversation_id = None` is a global
/// rule — the "Allow permanently" level shown in Settings → Allowed;
/// `Some(id)` is a conversation-scoped rule — the "Allow for this
/// conversation" level, never surfaced in Settings.
#[derive(Debug, Clone, Serialize)]
pub struct AllowedRule {
    pub id: i64,
    pub conversation_id: Option<i64>,
    pub kind: String,
    pub pattern: String,
    pub created_at: i64,
}

/// The Brainstorm pipeline's phases (v0.1.3, issue #68), in run order.
/// Stored on `conversations.brainstorm_phase`; `NULL` = pipeline not
/// started (or finished after Ship — the `done` marker clears it).
pub const BRAINSTORM_PHASES: [&str; 6] = ["ask", "blueprint", "carve", "dispatch", "tdd", "ship"];

/// Column lists shared by RETURNING/SELECT so every read maps in one order.
const CONVERSATION_COLUMNS: &str =
    "id, title, server_id, model_id, mode, unrestricted, brainstorm_phase, agent_kind, project_path, system_prompt, temperature, context_len, thinking, created_at, updated_at";
const MESSAGE_COLUMNS: &str =
    "id, conversation_id, role, content, thinking, images, skill_name, created_at";
const SKILL_COLUMNS: &str =
    "id, name, description, kind, enabled, path, size_bytes, created_at";
const ALLOWED_RULE_COLUMNS: &str = "id, conversation_id, kind, pattern, created_at";
const MCP_SERVER_COLUMNS: &str =
    "id, name, kind, command, env_vars, url, api_key, oauth_access, oauth_refresh, oauth_expires_at, enabled, created_at";
const MESSAGE_VARIANT_COLUMNS: &str =
    "id, message_id, content, thinking, model_id, aborted, ordinal, visible";
/// The variant ring's hard ceiling (issue #47, PRD Q9): creating the next
/// variant beyond this drops the oldest — FIFO, aborted attempts included.
/// Hard-coded per decision; not a setting.
const MAX_VARIANTS: usize = 10;

/// Column definitions of `conversations` — the single source the schema
/// creation and the migration rebuild (issue #60) both render, so a migrated
/// database carries exactly the schema a fresh one gets.
const CONVERSATIONS_TABLE_BODY: &str = r#"    id            INTEGER PRIMARY KEY,
    title         TEXT NOT NULL DEFAULT 'New conversation',
    server_id     INTEGER REFERENCES servers(id) ON DELETE SET NULL,
    model_id      TEXT,
    mode          TEXT NOT NULL DEFAULT 'natural' CHECK (mode IN ('natural', 'agent', 'brainstorm')),
    unrestricted  INTEGER NOT NULL DEFAULT 0,
    brainstorm_phase TEXT,
    agent_kind    TEXT CHECK (agent_kind IN ('claude_code', 'codex')),
    project_path  TEXT,
    system_prompt TEXT,
    temperature   REAL,
    context_len   INTEGER,
    thinking      INTEGER NOT NULL DEFAULT 0,
    created_at    INTEGER NOT NULL DEFAULT (unixepoch()),
    updated_at    INTEGER NOT NULL DEFAULT (unixepoch())"#;

/// The `CREATE TABLE` for conversations. The migration rebuild (issue #60)
/// first creates the replacement under `conversations_new`, so the name is a
/// parameter; only the schema pass adds `IF NOT EXISTS`.
fn conversations_ddl(name: &str, if_not_exists: bool) -> String {
    let guard = if if_not_exists { "IF NOT EXISTS " } else { "" };
    format!("CREATE TABLE {guard}{name} (\n{CONVERSATIONS_TABLE_BODY}\n);")
}

/// Schema applied on every open — all statements `IF NOT EXISTS` (or fully
/// idempotent). The conversations table comes from [`conversations_ddl`]
/// because the migration rebuild shares that exact definition (issue #60).
fn schema_batch() -> String {
    format!(
        r#"
CREATE TABLE IF NOT EXISTS servers (
    id        INTEGER PRIMARY KEY,
    name      TEXT NOT NULL,
    kind      TEXT NOT NULL CHECK (kind IN ('ollama', 'openai_compatible')),
    base_url  TEXT NOT NULL,
    api_key   TEXT,
    created_at INTEGER NOT NULL DEFAULT (unixepoch())
);

{}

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

-- Kept answers of the last assistant message (issues #43/#45): the anchor
-- row lives in `messages`; regeneration and mid-run stops append here
-- instead of destroying what the user already read. Exactly one variant per
-- anchor is visible, and the anchor row mirrors it (see `mirror_anchor`).
CREATE TABLE IF NOT EXISTS message_variants (
    id         INTEGER PRIMARY KEY,
    message_id INTEGER NOT NULL REFERENCES messages(id) ON DELETE CASCADE,
    content    TEXT NOT NULL,
    thinking   TEXT,
    model_id   TEXT,
    aborted    INTEGER NOT NULL DEFAULT 0,
    ordinal    INTEGER NOT NULL,
    visible    INTEGER NOT NULL DEFAULT 0
);

CREATE TABLE IF NOT EXISTS settings (
    id                    INTEGER PRIMARY KEY CHECK (id = 1),
    default_server_id     INTEGER REFERENCES servers(id) ON DELETE SET NULL,
    default_model_id      TEXT,
    default_system_prompt TEXT
);

CREATE TABLE IF NOT EXISTS skills (
    id          INTEGER PRIMARY KEY,
    name        TEXT NOT NULL,
    description TEXT NOT NULL DEFAULT '',
    kind        TEXT NOT NULL CHECK (kind IN ('package', 'markdown')),
    enabled     INTEGER NOT NULL DEFAULT 0,
    path        TEXT NOT NULL,
    size_bytes  INTEGER NOT NULL DEFAULT 0,
    created_at  INTEGER NOT NULL DEFAULT (unixepoch())
);

CREATE TABLE IF NOT EXISTS allowed_rules (
    id              INTEGER PRIMARY KEY,
    conversation_id INTEGER REFERENCES conversations(id) ON DELETE CASCADE,
    kind            TEXT NOT NULL CHECK (kind IN ('command', 'file', 'tool')),
    pattern         TEXT NOT NULL,
    created_at      INTEGER NOT NULL DEFAULT (unixepoch())
);

-- User-configured MCP servers (v0.1.4). A new table needs no rebuild
-- migration: `IF NOT EXISTS` gains it on the next open for every existing
-- database. `name` is unique by validation, not by constraint — the
-- `server__tool` tool naming depends on it, and the mutation methods
-- enforce it with a clear error.
CREATE TABLE IF NOT EXISTS mcp_servers (
    id               INTEGER PRIMARY KEY,
    name             TEXT NOT NULL,
    kind             TEXT NOT NULL CHECK (kind IN ('local', 'remote')),
    command          TEXT,
    env_vars         TEXT,
    url              TEXT,
    api_key          TEXT,
    oauth_access     TEXT,
    oauth_refresh    TEXT,
    oauth_expires_at INTEGER,
    enabled          INTEGER NOT NULL DEFAULT 0,
    created_at       INTEGER NOT NULL DEFAULT (unixepoch())
);

CREATE INDEX IF NOT EXISTS idx_messages_conversation ON messages(conversation_id);
CREATE INDEX IF NOT EXISTS idx_message_variants_message ON message_variants(message_id);
CREATE INDEX IF NOT EXISTS idx_conversations_updated ON conversations(updated_at);
CREATE INDEX IF NOT EXISTS idx_allowed_rules_conversation ON allowed_rules(conversation_id);

-- Full-text search over message bodies (external-content FTS5, kept in sync
-- by triggers so it can never drift from `messages`).
CREATE VIRTUAL TABLE IF NOT EXISTS messages_fts USING fts5(
    content,
    content = 'messages',
    content_rowid = 'id'
);

CREATE TRIGGER IF NOT EXISTS messages_fts_insert AFTER INSERT ON messages BEGIN
    INSERT INTO messages_fts(rowid, content) VALUES (new.id, new.content);
END;

CREATE TRIGGER IF NOT EXISTS messages_fts_delete AFTER DELETE ON messages BEGIN
    INSERT INTO messages_fts(messages_fts, rowid, content)
    VALUES ('delete', old.id, old.content);
END;

CREATE TRIGGER IF NOT EXISTS messages_fts_update AFTER UPDATE OF content ON messages BEGIN
    INSERT INTO messages_fts(messages_fts, rowid, content)
    VALUES ('delete', old.id, old.content);
    INSERT INTO messages_fts(rowid, content) VALUES (new.id, new.content);
END;
"#,
        conversations_ddl("conversations", true),
    )
}

pub struct Store {
    conn: Connection,
}

impl Store {
    /// Opens (or creates on first launch) the database at `path`, creating
    /// parent directories as needed.
    pub fn open(path: &Path) -> Result<Self> {
        if let Some(dir) = path.parent() {
            std::fs::create_dir_all(dir)?;
        }
        let conn = Connection::open(path)?;
        // WAL keeps reads cheap while a stream is being written; FKs make
        // message deletion a property of the schema, not of call sites.
        conn.pragma_update(None, "journal_mode", "WAL")?;
        conn.pragma_update(None, "foreign_keys", "ON")?;
        Self::migrate(&conn)?;
        Ok(Self { conn })
    }

    /// Creates the schema if it does not exist yet. Idempotent by design —
    /// every statement uses `IF NOT EXISTS`, and column additions are
    /// guarded by a `pragma_table_info` check so older database files
    /// migrate in place on reopen.
    fn migrate(conn: &Connection) -> Result<()> {
        conn.execute_batch(&schema_batch())?;
        // Column additions are guarded by pragma checks so older database
        // files migrate in place on reopen.
        let conversation_columns: Vec<String> = {
            let mut stmt = conn.prepare("SELECT name FROM pragma_table_info('conversations')")?;
            let rows = stmt.query_map([], |row| row.get::<_, String>(0))?;
            rows.collect::<std::result::Result<Vec<_>, _>>()?
        };
        if !conversation_columns.iter().any(|name| name == "agent_kind") {
            conn.execute(
                "ALTER TABLE conversations ADD COLUMN agent_kind TEXT
                 CHECK (agent_kind IN ('claude_code', 'codex'))",
                [],
            )?;
        }
        if !conversation_columns.iter().any(|name| name == "project_path") {
            conn.execute(
                "ALTER TABLE conversations ADD COLUMN project_path TEXT",
                [],
            )?;
        }
        // v0.1.3 (issue #68): the Brainstorm pipeline's current phase —
        // NULL until the pipeline starts. Added before the CHECK rebuild
        // below, so the rebuild's explicit SELECT always finds the column
        // no matter which migration a database still owes.
        if !conversation_columns.iter().any(|name| name == "brainstorm_phase") {
            conn.execute(
                "ALTER TABLE conversations ADD COLUMN brainstorm_phase TEXT",
                [],
            )?;
        }
        // v0.1.3 (PO fix): `unrestricted` stopped being a mode value and
        // became this per-conversation switch. The column must exist before
        // the CHECK rebuild (the rebuild copies it) and the row
        // normalization must run BEFORE that rebuild: databases migrated by
        // v0.1.2 still carry `mode = 'unrestricted'` rows, and the widened
        // CHECK would reject them mid-copy. One UPDATE folds each such row
        // into base mode `agent` with the switch flipped on — the exact
        // semantics the old mode had.
        if !conversation_columns.iter().any(|name| name == "unrestricted") {
            conn.execute(
                "ALTER TABLE conversations ADD COLUMN unrestricted INTEGER NOT NULL DEFAULT 0",
                [],
            )?;
        }
        conn.execute(
            "UPDATE conversations
             SET unrestricted = 1, mode = 'agent'
             WHERE mode = 'unrestricted'",
            [],
        )?;
        let has_system_prompt: i64 = conn.query_row(
            "SELECT COUNT(*) FROM pragma_table_info('settings')
             WHERE name = 'default_system_prompt'",
            [],
            |row| row.get(0),
        )?;
        if has_system_prompt == 0 {
            conn.execute(
                "ALTER TABLE settings ADD COLUMN default_system_prompt TEXT",
                [],
            )?;
        }
        let message_columns: Vec<String> = {
            let mut stmt = conn.prepare("SELECT name FROM pragma_table_info('messages')")?;
            let rows = stmt.query_map([], |row| row.get::<_, String>(0))?;
            rows.collect::<std::result::Result<Vec<_>, _>>()?
        };
        if !message_columns.iter().any(|name| name == "skill_name") {
            conn.execute("ALTER TABLE messages ADD COLUMN skill_name TEXT", [])?;
        }
        // Issue #42 normalization: databases from before the Natural-mode
        // ban may hold a CLI brain parked in `natural`; every open moves
        // those to `agent`. Idempotent — after the first run nothing matches.
        conn.execute(
            "UPDATE conversations SET mode = 'agent'
             WHERE agent_kind IS NOT NULL AND mode = 'natural'",
            [],
        )?;
        Self::widen_mode_check(conn)?;
        Ok(())
    }

    /// v0.1.2 (issue #60) + v0.1.3 (issue #68 + PO fix): reshapes the
    /// `conversations.mode` CHECK. v0.1.2 widened it to accept
    /// `unrestricted`; v0.1.3 first widened it again for `brainstorm`, and
    /// the PO fix now NARROWS it back — `unrestricted` is no longer a mode
    /// value, so the current CHECK accepts only `natural`, `agent` and
    /// `brainstorm`. `CREATE TABLE IF NOT EXISTS` never alters a live
    /// table, so a database opened under an older schema still carries
    /// the old CHECK and would silently keep rejecting/accepting the wrong
    /// values — the table is rebuilt in place (create-new / copy / drop /
    /// rename, one transaction), rows, indices and foreign keys preserved.
    /// Foreign keys go off for the duration: with them on, SQLite turns
    /// `DROP TABLE conversations` into an implicit `DELETE FROM` first,
    /// which would cascade-delete every message. Idempotent — the decision
    /// reads the live CREATE statement and skips only when it already
    /// matches the target shape (`brainstorm` present, `unrestricted`
    /// gone). Both older shapes — the v0.1.2 CHECK with `unrestricted` and
    /// the interim v0.1.3 one carrying both — rebuild here, the reverse of
    /// the usual widen-only skip condition.
    fn widen_mode_check(conn: &Connection) -> Result<()> {
        let create_sql: Option<String> = conn
            .query_row(
                "SELECT sql FROM sqlite_master WHERE type = 'table' AND name = 'conversations'",
                [],
                |row| row.get(0),
            )
            .map(Some)
            .or_else(|err| match err {
                rusqlite::Error::QueryReturnedNoRows => Ok(None),
                other => Err(StoreError::from(other)),
            })?;
        if create_sql.is_none_or(|sql| {
            sql.contains("'brainstorm'") && !sql.contains("'unrestricted'")
        }) {
            return Ok(());
        }
        conn.pragma_update(None, "foreign_keys", "OFF")?;
        let result = Self::rebuild_conversations(conn);
        conn.pragma_update(None, "foreign_keys", "ON")?;
        result
    }

    /// The rebuild itself — runs with foreign keys already off. One
    /// transaction: either the whole swap lands or the old table stays
    /// untouched. Ids are copied explicitly, so the messages' FK references
    /// resolve to the renamed table exactly as before.
    fn rebuild_conversations(conn: &Connection) -> Result<()> {
        let tx = conn.unchecked_transaction()?;
        tx.execute_batch(&format!(
            r#"
            {}
            INSERT INTO conversations_new (
                     id, title, server_id, model_id, mode, unrestricted, brainstorm_phase, agent_kind, project_path,
                     system_prompt, temperature, context_len, thinking, created_at, updated_at)
                SELECT id, title, server_id, model_id, mode, unrestricted, brainstorm_phase, agent_kind, project_path,
                     system_prompt, temperature, context_len, thinking, created_at, updated_at
                FROM conversations;
            DROP TABLE conversations;
            ALTER TABLE conversations_new RENAME TO conversations;
            CREATE INDEX idx_conversations_updated ON conversations(updated_at);
            "#,
            conversations_ddl("conversations_new", false),
        ))?;
        tx.commit()?;
        Ok(())
    }

    /// Creates a conversation. `None` title falls back to the schema default.
    pub fn create_conversation(&self, title: Option<&str>) -> Result<Conversation> {
        match title {
            Some(t) => self.conn.query_row(
                &format!("INSERT INTO conversations (title) VALUES (?1) RETURNING {CONVERSATION_COLUMNS}"),
                [t],
                row_to_conversation,
            ),
            None => self.conn.query_row(
                &format!("INSERT INTO conversations DEFAULT VALUES RETURNING {CONVERSATION_COLUMNS}"),
                [],
                row_to_conversation,
            ),
        }
        .map_err(StoreError::from)
    }

    /// One conversation by id.
    pub fn get_conversation(&self, id: i64) -> Result<Conversation> {
        self.conn
            .query_row(
                &format!("SELECT {CONVERSATION_COLUMNS} FROM conversations WHERE id = ?1"),
                [id],
                row_to_conversation,
            )
            .map_err(StoreError::from)
    }

    /// Conversations, most recently active first.
    pub fn list_conversations(&self) -> Result<Vec<Conversation>> {
        let mut stmt = self.conn.prepare(&format!(
            "SELECT {CONVERSATION_COLUMNS} FROM conversations
             ORDER BY updated_at DESC, id DESC"
        ))?;
        let rows = stmt.query_map([], row_to_conversation)?;
        rows.collect::<std::result::Result<Vec<_>, _>>()
            .map_err(StoreError::from)
    }

    /// Renames a conversation. The `updated_at` trigger bumps the timestamp,
    /// which also moves it to the top of the sidebar.
    pub fn rename_conversation(&self, id: i64, title: &str) -> Result<()> {
        let changed = self.conn.execute(
            "UPDATE conversations SET title = ?1 WHERE id = ?2",
            rusqlite::params![title, id],
        )?;
        if changed == 0 {
            return Err(StoreError::Sqlite(rusqlite::Error::QueryReturnedNoRows));
        }
        Ok(())
    }

    /// Bumps `updated_at` so the conversation moves to the top of the sidebar
    /// after activity (the schema has no trigger for updates).
    pub fn touch_conversation(&self, id: i64) -> Result<()> {
        self.conn.execute(
            "UPDATE conversations SET updated_at = unixepoch() WHERE id = ?1",
            [id],
        )?;
        Ok(())
    }

    /// Auto-title: derives a short title from the first user message, applied
    /// only while the title still holds the schema default — so a manual
    /// rename is never overwritten and the title is set exactly once.
    pub fn maybe_autotitle(&self, id: i64, first_user_message: &str) -> Result<bool> {
        let title = autotitle_from(first_user_message);
        let changed = self.conn.execute(
            "UPDATE conversations SET title = ?1 WHERE id = ?2 AND title = 'New conversation'",
            rusqlite::params![title, id],
        )?;
        Ok(changed > 0)
    }

    /// Pins the server/model pair this conversation talks to. `None` values
    /// fall back to the Settings defaults at send time.
    pub fn set_conversation_model(
        &self,
        id: i64,
        server_id: Option<i64>,
        model_id: Option<&str>,
    ) -> Result<()> {
        let changed = self.conn.execute(
            "UPDATE conversations SET server_id = ?1, model_id = ?2 WHERE id = ?3",
            rusqlite::params![server_id, model_id, id],
        )?;
        if changed == 0 {
            return Err(StoreError::Sqlite(rusqlite::Error::QueryReturnedNoRows));
        }
        Ok(())
    }

    /// Switches the conversation's mode: `natural` (chat), `agent` (a
    /// headless coding agent, permission gates on) or `brainstorm`
    /// (v0.1.3, issue #68 — agent semantics extended with the bundled
    /// planning pipeline). `unrestricted` is NOT a mode anymore (v0.1.3 PO
    /// fix) — the gate-less behavior moved to the per-conversation switch
    /// ([`Store::set_conversation_unrestricted`]). Unknown modes are
    /// rejected before SQL. Natural is a server-brain mode (issue #42): a
    /// CLI brain has computer access even read-only, so the switch is
    /// refused when the conversation's brain is Claude Code or Codex; every
    /// other mode — `brainstorm` included — stays valid for both brain
    /// classes.
    pub fn set_conversation_mode(&self, id: i64, mode: &str) -> Result<()> {
        if mode != "natural" && mode != "agent" && mode != "brainstorm" {
            return Err(StoreError::UnknownKind(mode.to_string()));
        }
        if mode == "natural" {
            let agent_kind: Option<String> = self
                .conn
                .query_row(
                    "SELECT agent_kind FROM conversations WHERE id = ?1",
                    [id],
                    |row| row.get(0),
                )
                .map_err(StoreError::from)?;
            if agent_kind.is_some() {
                return Err(StoreError::NaturalUnavailable);
            }
        }
        let changed = self.conn.execute(
            "UPDATE conversations SET mode = ?1 WHERE id = ?2",
            rusqlite::params![mode, id],
        )?;
        if changed == 0 {
            return Err(StoreError::Sqlite(rusqlite::Error::QueryReturnedNoRows));
        }
        Ok(())
    }

    /// Flips the per-conversation Unrestricted switch (v0.1.3 PO fix). On,
    /// every send runs with the old Unrestricted-mode semantics — full
    /// access, every confirmation gate off — regardless of the selected
    /// mode; off, the mode's own gates stand. The switch rides along across
    /// mode changes and forks, exactly like the Brainstorm phase.
    pub fn set_conversation_unrestricted(&self, id: i64, unrestricted: bool) -> Result<()> {
        let changed = self.conn.execute(
            "UPDATE conversations SET unrestricted = ?1 WHERE id = ?2",
            rusqlite::params![unrestricted, id],
        )?;
        if changed == 0 {
            return Err(StoreError::Sqlite(rusqlite::Error::QueryReturnedNoRows));
        }
        Ok(())
    }

    /// Persists the Brainstorm pipeline's current phase (v0.1.3, issue #71).
    /// `None` clears the column — the pipeline has not started yet, or the
    /// `done` marker has just closed it. Values outside the six-phase set
    /// are rejected before SQL; switching modes never touches the phase —
    /// it simply rides along until a marker or this API changes it.
    pub fn set_brainstorm_phase(&self, id: i64, phase: Option<&str>) -> Result<()> {
        if let Some(phase) = phase {
            if !BRAINSTORM_PHASES.contains(&phase) {
                return Err(StoreError::UnknownKind(phase.to_string()));
            }
        }
        let changed = self.conn.execute(
            "UPDATE conversations SET brainstorm_phase = ?1 WHERE id = ?2",
            rusqlite::params![phase, id],
        )?;
        if changed == 0 {
            return Err(StoreError::Sqlite(rusqlite::Error::QueryReturnedNoRows));
        }
        Ok(())
    }

    /// Configures an Agent conversation in one write: which agent runs and in
    /// which project folder. Also flips the mode to `agent` — an agent pick
    /// without the mode is a state the UI never creates. `agent_kind = None`
    /// means the brain is a server model (the conversation's model pin).
    pub fn set_conversation_agent(
        &self,
        id: i64,
        agent_kind: Option<AgentKind>,
        project_path: &str,
    ) -> Result<()> {
        let changed = self.conn.execute(
            "UPDATE conversations
             SET agent_kind = ?1, project_path = ?2, mode = 'agent'
             WHERE id = ?3",
            rusqlite::params![
                agent_kind.map(|kind| kind.as_str()),
                project_path,
                id
            ],
        )?;
        if changed == 0 {
            return Err(StoreError::Sqlite(rusqlite::Error::QueryReturnedNoRows));
        }
        Ok(())
    }

    /// Switches the conversation's brain between a server model (`None`) and
    /// a headless CLI agent. Picking a CLI flips the mode to `agent` in the
    /// same write (issue #42) — a CLI brain never sits in Natural. Dropping
    /// back to a server model keeps the mode as-is. The server pin
    /// (server_id/model_id) is never cleared: it simply becomes irrelevant
    /// while a CLI is the brain.
    pub fn set_conversation_brain(&self, id: i64, agent_kind: Option<AgentKind>) -> Result<()> {
        let changed = self.conn.execute(
            "UPDATE conversations
             SET agent_kind = ?1,
                 mode = CASE WHEN ?1 IS NOT NULL THEN 'agent' ELSE mode END
             WHERE id = ?2",
            rusqlite::params![agent_kind.map(|kind| kind.as_str()), id],
        )?;
        if changed == 0 {
            return Err(StoreError::Sqlite(rusqlite::Error::QueryReturnedNoRows));
        }
        Ok(())
    }

    /// Persists the per-conversation chat settings in one write. `None`
    /// clears system prompt / temperature / context length (the request then
    /// omits them). Reasoning (`thinking`) is always on — no per-row toggle.
    pub fn set_conversation_settings(
        &self,
        id: i64,
        system_prompt: Option<&str>,
        temperature: Option<f64>,
        context_len: Option<i64>,
    ) -> Result<()> {
        let changed = self.conn.execute(
            "UPDATE conversations
             SET system_prompt = ?1, temperature = ?2, context_len = ?3
             WHERE id = ?4",
            rusqlite::params![system_prompt, temperature, context_len, id],
        )?;
        if changed == 0 {
            return Err(StoreError::Sqlite(rusqlite::Error::QueryReturnedNoRows));
        }
        Ok(())
    }

    /// Deletes a conversation; its messages go with it (FK ON DELETE CASCADE)
    /// and the FTS index is cleaned by trigger.
    pub fn delete_conversation(&self, id: i64) -> Result<()> {
        let changed = self
            .conn
            .execute("DELETE FROM conversations WHERE id = ?1", [id])?;
        if changed == 0 {
            return Err(StoreError::Sqlite(rusqlite::Error::QueryReturnedNoRows));
        }
        Ok(())
    }

    // ---- Servers ----------------------------------------------------------

    /// Creates a server. The schema CHECK validates `kind`.
    pub fn create_server(
        &self,
        name: &str,
        kind: &str,
        base_url: &str,
        api_key: Option<&str>,
    ) -> Result<Server> {
        ServerKind::parse(kind)?;
        self.conn
            .query_row(
                "INSERT INTO servers (name, kind, base_url, api_key) VALUES (?1, ?2, ?3, ?4)
                 RETURNING id, name, kind, base_url, api_key",
                rusqlite::params![name, kind, base_url, api_key],
                row_to_server,
            )
            .map_err(StoreError::from)
    }

    pub fn list_servers(&self) -> Result<Vec<Server>> {
        let mut stmt = self.conn.prepare(
            "SELECT id, name, kind, base_url, api_key FROM servers ORDER BY id",
        )?;
        let rows = stmt.query_map([], row_to_server)?;
        rows.collect::<std::result::Result<Vec<_>, _>>()
            .map_err(StoreError::from)
    }

    pub fn get_server(&self, id: i64) -> Result<Server> {
        self.conn
            .query_row(
                "SELECT id, name, kind, base_url, api_key FROM servers WHERE id = ?1",
                [id],
                row_to_server,
            )
            .map_err(StoreError::from)
    }

    /// Rewrites all editable fields. `api_key = None` clears the key.
    pub fn update_server(
        &self,
        id: i64,
        name: &str,
        kind: &str,
        base_url: &str,
        api_key: Option<&str>,
    ) -> Result<()> {
        ServerKind::parse(kind)?;
        let changed = self.conn.execute(
            "UPDATE servers SET name = ?1, kind = ?2, base_url = ?3, api_key = ?4 WHERE id = ?5",
            rusqlite::params![name, kind, base_url, api_key, id],
        )?;
        if changed == 0 {
            return Err(StoreError::Sqlite(rusqlite::Error::QueryReturnedNoRows));
        }
        Ok(())
    }

    /// Deletes a server. Conversations referencing it keep their messages and
    /// stay openable — the FK is ON DELETE SET NULL, a schema property, so no
    /// call site can forget it.
    pub fn delete_server(&self, id: i64) -> Result<()> {
        let changed = self.conn.execute("DELETE FROM servers WHERE id = ?1", [id])?;
        if changed == 0 {
            return Err(StoreError::Sqlite(rusqlite::Error::QueryReturnedNoRows));
        }
        Ok(())
    }

    // ---- MCP servers (v0.1.4) ----------------------------------------------

    /// Creates an MCP server row. The kind is validated before SQL (a clear
    /// error instead of the CHECK's), the name's uniqueness is enforced by
    /// validation — both add and edit refuse a duplicate — and `enabled`
    /// always starts at the schema default 0: an added server connects when
    /// the user (or the sign-in flow) enables it.
    pub fn create_mcp_server(
        &self,
        name: &str,
        kind: &str,
        command: Option<&str>,
        env_vars: Option<&str>,
        url: Option<&str>,
        api_key: Option<&str>,
    ) -> Result<McpServer> {
        validate_mcp_kind(kind)?;
        self.ensure_mcp_name_free(name, None)?;
        self.conn
            .query_row(
                &format!(
                    "INSERT INTO mcp_servers (name, kind, command, env_vars, url, api_key)
                     VALUES (?1, ?2, ?3, ?4, ?5, ?6)
                     RETURNING {MCP_SERVER_COLUMNS}"
                ),
                rusqlite::params![name, kind, command, env_vars, url, api_key],
                row_to_mcp_server,
            )
            .map_err(StoreError::from)
    }

    pub fn list_mcp_servers(&self) -> Result<Vec<McpServer>> {
        let mut stmt = self.conn.prepare(&format!(
            "SELECT {MCP_SERVER_COLUMNS} FROM mcp_servers ORDER BY id"
        ))?;
        let rows = stmt.query_map([], row_to_mcp_server)?;
        rows.collect::<std::result::Result<Vec<_>, _>>()
            .map_err(StoreError::from)
    }

    pub fn get_mcp_server(&self, id: i64) -> Result<McpServer> {
        self.conn
            .query_row(
                &format!("SELECT {MCP_SERVER_COLUMNS} FROM mcp_servers WHERE id = ?1"),
                [id],
                row_to_mcp_server,
            )
            .map_err(StoreError::from)
    }

    /// Rewrites all editable fields. `api_key = None` clears the key; the
    /// OAuth columns are deliberately untouched — an edit must not throw
    /// away a working sign-in.
    pub fn update_mcp_server(
        &self,
        id: i64,
        name: &str,
        kind: &str,
        command: Option<&str>,
        env_vars: Option<&str>,
        url: Option<&str>,
        api_key: Option<&str>,
    ) -> Result<()> {
        validate_mcp_kind(kind)?;
        self.ensure_mcp_name_free(name, Some(id))?;
        let changed = self.conn.execute(
            "UPDATE mcp_servers
             SET name = ?1, kind = ?2, command = ?3, env_vars = ?4, url = ?5, api_key = ?6
             WHERE id = ?7",
            rusqlite::params![name, kind, command, env_vars, url, api_key, id],
        )?;
        if changed == 0 {
            return Err(StoreError::Sqlite(rusqlite::Error::QueryReturnedNoRows));
        }
        Ok(())
    }

    /// Deletes an MCP server row. Nothing references it (tools are resolved
    /// through the manager at call time), so a plain delete is enough.
    pub fn delete_mcp_server(&self, id: i64) -> Result<()> {
        let changed = self.conn.execute("DELETE FROM mcp_servers WHERE id = ?1", [id])?;
        if changed == 0 {
            return Err(StoreError::Sqlite(rusqlite::Error::QueryReturnedNoRows));
        }
        Ok(())
    }

    /// Persists the enable/disable toggle. Disabled servers never connect at
    /// startup and their tools never reach the model.
    pub fn set_mcp_server_enabled(&self, id: i64, enabled: bool) -> Result<()> {
        let changed = self.conn.execute(
            "UPDATE mcp_servers SET enabled = ?1 WHERE id = ?2",
            rusqlite::params![enabled, id],
        )?;
        if changed == 0 {
            return Err(StoreError::Sqlite(rusqlite::Error::QueryReturnedNoRows));
        }
        Ok(())
    }

    /// Stores (or clears with `None`s) the OAuth tokens a Sign-in obtained.
    /// Plaintext at rest, the same precedent as `servers.api_key`.
    pub fn set_mcp_server_oauth(
        &self,
        id: i64,
        access: Option<&str>,
        refresh: Option<&str>,
        expires_at: Option<i64>,
    ) -> Result<()> {
        let changed = self.conn.execute(
            "UPDATE mcp_servers SET oauth_access = ?1, oauth_refresh = ?2, oauth_expires_at = ?3
             WHERE id = ?4",
            rusqlite::params![access, refresh, expires_at, id],
        )?;
        if changed == 0 {
            return Err(StoreError::Sqlite(rusqlite::Error::QueryReturnedNoRows));
        }
        Ok(())
    }

    /// Refuses a name another MCP server row already holds. `except_id`
    /// lets the edit path keep a row's own name.
    fn ensure_mcp_name_free(&self, name: &str, except_id: Option<i64>) -> Result<()> {
        let taken: i64 = self.conn.query_row(
            "SELECT COUNT(*) FROM mcp_servers WHERE name = ?1 AND id IS NOT ?2",
            rusqlite::params![name, except_id],
            |row| row.get(0),
        )?;
        if taken > 0 {
            return Err(StoreError::DuplicateMcpName(name.to_string()));
        }
        Ok(())
    }

    // ---- Skills -------------------------------------------------------------

    /// Creates a skill metadata row (library files are the SkillStore's job).
    /// `enabled` starts at 0 — schema default; skills ship disabled.
    pub fn create_skill(
        &self,
        name: &str,
        description: &str,
        kind: &str,
        path: &Path,
        size_bytes: i64,
    ) -> Result<Skill> {
        SkillKind::parse(kind)?;
        self.conn
            .query_row(
                &format!(
                    "INSERT INTO skills (name, description, kind, path, size_bytes)
                     VALUES (?1, ?2, ?3, ?4, ?5)
                     RETURNING {SKILL_COLUMNS}"
                ),
                rusqlite::params![name, description, kind, path.to_string_lossy(), size_bytes],
                row_to_skill,
            )
            .map_err(StoreError::from)
    }

    pub fn list_skills(&self) -> Result<Vec<Skill>> {
        let mut stmt = self.conn.prepare(&format!(
            "SELECT {SKILL_COLUMNS} FROM skills ORDER BY name COLLATE NOCASE"
        ))?;
        let rows = stmt.query_map([], row_to_skill)?;
        rows.collect::<std::result::Result<Vec<_>, _>>()
            .map_err(StoreError::from)
    }

    pub fn get_skill(&self, id: i64) -> Result<Skill> {
        self.conn
            .query_row(
                &format!("SELECT {SKILL_COLUMNS} FROM skills WHERE id = ?1"),
                [id],
                row_to_skill,
            )
            .map_err(StoreError::from)
    }

    pub fn set_skill_enabled(&self, id: i64, enabled: bool) -> Result<()> {
        let changed = self.conn.execute(
            "UPDATE skills SET enabled = ?1 WHERE id = ?2",
            rusqlite::params![enabled, id],
        )?;
        if changed == 0 {
            return Err(StoreError::Sqlite(rusqlite::Error::QueryReturnedNoRows));
        }
        Ok(())
    }

    /// Re-accounts content size after an edit.
    pub fn update_skill_size(&self, id: i64, size_bytes: i64) -> Result<()> {
        let changed = self.conn.execute(
            "UPDATE skills SET size_bytes = ?1 WHERE id = ?2",
            rusqlite::params![size_bytes, id],
        )?;
        if changed == 0 {
            return Err(StoreError::Sqlite(rusqlite::Error::QueryReturnedNoRows));
        }
        Ok(())
    }

    /// Repoints a skill's library path — the library migration's write side
    /// (v0.1.3 PO fix): the library moved to the global `~/.klepai/skills`,
    /// and every existing row must follow the copied files.
    pub fn update_skill_path(&self, id: i64, path: &Path) -> Result<()> {
        let changed = self.conn.execute(
            "UPDATE skills SET path = ?1 WHERE id = ?2",
            rusqlite::params![path.to_string_lossy(), id],
        )?;
        if changed == 0 {
            return Err(StoreError::Sqlite(rusqlite::Error::QueryReturnedNoRows));
        }
        Ok(())
    }

    pub fn delete_skill(&self, id: i64) -> Result<()> {
        let changed = self.conn.execute("DELETE FROM skills WHERE id = ?1", [id])?;
        if changed == 0 {
            return Err(StoreError::Sqlite(rusqlite::Error::QueryReturnedNoRows));
        }
        Ok(())
    }

    pub fn rename_skill(&self, id: i64, name: &str) -> Result<()> {
        let changed = self.conn.execute(
            "UPDATE skills SET name = ?1 WHERE id = ?2",
            rusqlite::params![name, id],
        )?;
        if changed == 0 {
            return Err(StoreError::Sqlite(rusqlite::Error::QueryReturnedNoRows));
        }
        Ok(())
    }

    // ---- Allowed rules (issue #28) -----------------------------------------

    /// Records one standing permission. `conversation_id = None` marks the
    /// global "Allow permanently" level; `Some(id)` scopes the rule to one
    /// conversation ("Allow for this conversation").
    pub fn add_allowed_rule(
        &self,
        conversation_id: Option<i64>,
        kind: AllowedKind,
        pattern: &str,
    ) -> Result<AllowedRule> {
        self.conn.query_row(
            &format!(
                "INSERT INTO allowed_rules (conversation_id, kind, pattern)
                 VALUES (?1, ?2, ?3)
                 RETURNING {ALLOWED_RULE_COLUMNS}"
            ),
            rusqlite::params![conversation_id, kind.as_str(), pattern],
            row_to_allowed_rule,
        )
        .map_err(StoreError::from)
    }

    /// Global rules only — the Settings → Allowed list.
    pub fn list_global_allowed_rules(&self) -> Result<Vec<AllowedRule>> {
        let mut stmt = self.conn.prepare(&format!(
            "SELECT {ALLOWED_RULE_COLUMNS} FROM allowed_rules
             WHERE conversation_id IS NULL ORDER BY id"
        ))?;
        let rows = stmt.query_map([], row_to_allowed_rule)?;
        rows.collect::<std::result::Result<Vec<_>, _>>()
            .map_err(StoreError::from)
    }

    /// Global rules plus the conversation's own — the effective set the
    /// permission gate consults before showing an ask to the user.
    pub fn rules_for_conversation(&self, conversation_id: i64) -> Result<Vec<AllowedRule>> {
        let mut stmt = self.conn.prepare(&format!(
            "SELECT {ALLOWED_RULE_COLUMNS} FROM allowed_rules
             WHERE conversation_id IS NULL OR conversation_id = ?1 ORDER BY id"
        ))?;
        let rows = stmt.query_map([conversation_id], row_to_allowed_rule)?;
        rows.collect::<std::result::Result<Vec<_>, _>>()
            .map_err(StoreError::from)
    }

    /// Removes one rule (Settings → Allowed delete).
    pub fn delete_allowed_rule(&self, id: i64) -> Result<()> {
        let changed = self
            .conn
            .execute("DELETE FROM allowed_rules WHERE id = ?1", [id])?;
        if changed == 0 {
            return Err(StoreError::Sqlite(rusqlite::Error::QueryReturnedNoRows));
        }
        Ok(())
    }

    // ---- Messages ---------------------------------------------------------

    /// Inserts a message with the full payload used by chat (thinking, image
    /// attachments and the invoked-skill name included).
    pub fn insert_message_full(
        &self,
        conversation_id: i64,
        role: &str,
        content: &str,
        thinking: Option<&str>,
        images: &[String],
        skill_name: Option<&str>,
    ) -> Result<Message> {
        let images_json = serde_json::to_string(images)
            .map_err(|e| StoreError::Sqlite(rusqlite::Error::ToSqlConversionFailure(e.into())))?;
        self.conn.query_row(
            &format!(
                "INSERT INTO messages (conversation_id, role, content, thinking, images, skill_name)
                 VALUES (?1, ?2, ?3, ?4, ?5, ?6)
                 RETURNING {MESSAGE_COLUMNS}"
            ),
            rusqlite::params![conversation_id, role, content, thinking, images_json, skill_name],
            row_to_message,
        )
        .map_err(StoreError::from)
    }

    /// Inserts a plain message. Kept for simple call sites and tests.
    pub fn insert_message(
        &self,
        conversation_id: i64,
        role: &str,
        content: &str,
    ) -> Result<i64> {
        self.insert_message_full(conversation_id, role, content, None, &[], None)
            .map(|m| m.id)
    }

    /// Messages of a conversation, oldest first.
    pub fn list_messages(&self, conversation_id: i64) -> Result<Vec<Message>> {
        let mut stmt = self.conn.prepare(&format!(
            "SELECT {MESSAGE_COLUMNS} FROM messages WHERE conversation_id = ?1 ORDER BY id"
        ))?;
        let rows = stmt.query_map([conversation_id], row_to_message)?;
        rows.collect::<std::result::Result<Vec<_>, _>>()
            .map_err(StoreError::from)
    }

    // ---- Message control (edit / regenerate / delete) ----------------------

    /// One message by id.
    pub fn get_message(&self, id: i64) -> Result<Message> {
        self.conn
            .query_row(
                &format!("SELECT {MESSAGE_COLUMNS} FROM messages WHERE id = ?1"),
                [id],
                row_to_message,
            )
            .map_err(StoreError::from)
    }

    /// Newest message of a conversation, if any.
    pub fn last_message(&self, conversation_id: i64) -> Result<Option<Message>> {
        self.conn
            .query_row(
                &format!(
                    "SELECT {MESSAGE_COLUMNS} FROM messages
                     WHERE conversation_id = ?1 ORDER BY id DESC LIMIT 1"
                ),
                [conversation_id],
                row_to_message,
            )
            .map(Some)
            .or_else(|err| match err {
                rusqlite::Error::QueryReturnedNoRows => Ok(None),
                other => Err(StoreError::from(other)),
            })
    }

    /// Deletes one message; the FTS index is cleaned by trigger.
    pub fn delete_message(&self, id: i64) -> Result<()> {
        let changed = self.conn.execute("DELETE FROM messages WHERE id = ?1", [id])?;
        if changed == 0 {
            return Err(StoreError::Sqlite(rusqlite::Error::QueryReturnedNoRows));
        }
        Ok(())
    }

    /// Rewrites one message's content in place; the FTS index follows by
    /// trigger.
    pub fn update_message_content(&self, id: i64, content: &str) -> Result<()> {
        let changed = self.conn.execute(
            "UPDATE messages SET content = ?1 WHERE id = ?2",
            rusqlite::params![content, id],
        )?;
        if changed == 0 {
            return Err(StoreError::Sqlite(rusqlite::Error::QueryReturnedNoRows));
        }
        Ok(())
    }

    /// Deletes every message of the conversation strictly after `after_id` —
    /// id order is the conversation path in the Alpha. Returns how many were
    /// removed; the FTS index follows row by row by trigger.
    pub fn truncate_after(&self, conversation_id: i64, after_id: i64) -> Result<usize> {
        let changed = self.conn.execute(
            "DELETE FROM messages WHERE conversation_id = ?1 AND id > ?2",
            rusqlite::params![conversation_id, after_id],
        )?;
        Ok(changed)
    }

    // ---- Message variants (issues #43/#45) --------------------------------

    /// Variants of the conversation's last assistant message (the only
    /// anchor the UI navigates), oldest first. Empty when that answer has
    /// no variants yet — a plain send keeps none until the first
    /// regenerate click or a mid-run stop.
    pub fn list_variants(&self, conversation_id: i64) -> Result<Vec<MessageVariant>> {
        match last_assistant_id(&self.conn, conversation_id)? {
            Some(id) => variants_of(&self.conn, id),
            None => Ok(Vec::new()),
        }
    }

    /// Removes every variant row of the conversation's last assistant
    /// answer (issue #46). Pruning happens at send time — the follow-up
    /// user message lands and the ring goes with it — so the database
    /// stays clean by design instead of lazily. Nothing the user read is
    /// lost: the answer row already mirrors the displayed variant (issue
    /// #43's context invariant), and that text simply stays as the
    /// message. Returns how many rows went away; a send into a thread
    /// with no answer (or one that never grew a ring) removes nothing.
    pub fn prune_variants(&self, conversation_id: i64) -> Result<usize> {
        match last_assistant_id(&self.conn, conversation_id)? {
            Some(anchor_id) => {
                let removed = self.conn.execute(
                    "DELETE FROM message_variants WHERE message_id = ?1",
                    [anchor_id],
                )?;
                Ok(removed)
            }
            None => Ok(0),
        }
    }

    /// Appends one variant to the anchor's ring and makes it the visible
    /// one, mirroring its content into the anchor row (issue #43's context
    /// invariant). A zero-content abort (issue #45) keeps nothing — nothing
    /// worth reading arrived — so it writes no row and returns Ok(None).
    pub fn append_variant(
        &self,
        anchor: &Message,
        content: &str,
        thinking: Option<&str>,
        model_id: Option<&str>,
        aborted: bool,
    ) -> Result<Option<MessageVariant>> {
        if aborted && content.is_empty() {
            return Ok(None);
        }
        let tx = self.conn.unchecked_transaction()?;
        // FIFO cap (issue #47): the ring never holds more than MAX_VARIANTS
        // rows. Room for the incoming variant is made by dropping the oldest,
        // then renumbering the survivors so ordinals stay contiguous 1..n.
        // Aborted attempts count like any other — evidence kept in the same
        // ring. Whichever rows fall off, the visible marker ends on the
        // incoming variant (the append below marks it), and `mirror_anchor`
        // follows that, so the anchor row never loses its content.
        let ring = variants_of(&tx, anchor.id)?;
        if ring.len() >= MAX_VARIANTS {
            let evict = ring.len() + 1 - MAX_VARIANTS;
            for variant in &ring[..evict] {
                tx.execute("DELETE FROM message_variants WHERE id = ?1", [variant.id])?;
            }
            for (position, variant) in ring[evict..].iter().enumerate() {
                tx.execute(
                    "UPDATE message_variants SET ordinal = ?1 WHERE id = ?2",
                    rusqlite::params![(position + 1) as i64, variant.id],
                )?;
            }
        }
        let next = next_ordinal(&tx, anchor.id)?;
        // Exactly one visible variant per anchor: the one just appended.
        tx.execute(
            "UPDATE message_variants SET visible = 0 WHERE message_id = ?1",
            [anchor.id],
        )?;
        tx.execute(
            "INSERT INTO message_variants (message_id, content, thinking, model_id, aborted, ordinal, visible)
             VALUES (?1, ?2, ?3, ?4, ?5, ?6, 1)",
            rusqlite::params![anchor.id, content, thinking, model_id, aborted, next],
        )?;
        let id = tx.last_insert_rowid();
        mirror_anchor(&tx, anchor.id)?;
        tx.commit()?;
        let variant = self
            .conn
            .query_row(
                &format!(
                    "SELECT {MESSAGE_VARIANT_COLUMNS} FROM message_variants WHERE id = ?1"
                ),
                [id],
                row_to_variant,
            )
            .map_err(StoreError::from)?;
        Ok(Some(variant))
    }

    /// Turns the anchor's current content into variant 1 on the first
    /// regenerate click (idempotent — a ring that already exists is left
    /// alone; an empty anchor keeps nothing). `model_id` is the best-known
    /// producer: the model resolved at regenerate time, since answers from
    /// before the variant capture carry no model stamp.
    pub fn ensure_anchor_variant(&self, anchor: &Message, model_id: Option<&str>) -> Result<()> {
        if anchor.content.is_empty() {
            return Ok(());
        }
        if !variants_of(&self.conn, anchor.id)?.is_empty() {
            return Ok(());
        }
        self.append_variant(
            anchor,
            &anchor.content,
            anchor.thinking.as_deref(),
            model_id,
            false,
        )?;
        Ok(())
    }

    /// Shows one variant: flips the visible marker across its anchor's ring
    /// and mirrors the shown variant into the anchor row, so the flat
    /// history path keeps serving exactly what the bubble displays.
    pub fn show_variant(&self, variant_id: i64) -> Result<()> {
        let message_id: i64 = self
            .conn
            .query_row(
                "SELECT message_id FROM message_variants WHERE id = ?1",
                [variant_id],
                |row| row.get(0),
            )
            .map_err(StoreError::from)?;
        let tx = self.conn.unchecked_transaction()?;
        tx.execute(
            "UPDATE message_variants SET visible = (id = ?1) WHERE message_id = ?2",
            rusqlite::params![variant_id, message_id],
        )?;
        mirror_anchor(&tx, message_id)?;
        tx.commit()?;
        Ok(())
    }

    /// Forks the conversation at `from_message_id`: that message and
    /// everything after it are copied into a brand-new conversation; nothing
    /// before is cloned and the original is left byte-identical. The fork
    /// inherits the conversation settings (server/model pin included) plus
    /// the mode, the Unrestricted switch and the Brainstorm pipeline phase
    /// (v0.1.3) and takes its title from the message it starts at.
    pub fn fork_conversation(
        &self,
        conversation_id: i64,
        from_message_id: i64,
    ) -> Result<Conversation> {
        // Fails loudly when either the conversation or the message is gone,
        // and when the message lives somewhere else.
        self.get_conversation(conversation_id)?;
        let start = self.get_message(from_message_id)?;
        if start.conversation_id != conversation_id {
            return Err(StoreError::Sqlite(
                rusqlite::Error::InvalidParameterName(
                    "message does not belong to this conversation".into(),
                ),
            ));
        }
        let title = autotitle_from(&start.content);

        let tx = self.conn.unchecked_transaction()?;
        tx.execute(
            "INSERT INTO conversations (title, server_id, model_id, mode, unrestricted, brainstorm_phase, system_prompt, temperature, context_len, thinking)
             SELECT ?1, server_id, model_id, mode, unrestricted, brainstorm_phase, system_prompt, temperature, context_len, thinking
             FROM conversations WHERE id = ?2",
            rusqlite::params![title, conversation_id],
        )?;
        let new_id = tx.last_insert_rowid();
        tx.execute(
            "INSERT INTO messages (conversation_id, role, content, thinking, images, skill_name, created_at)
             SELECT ?1, role, content, thinking, images, skill_name, created_at
             FROM messages
             WHERE conversation_id = ?2 AND id >= ?3
             ORDER BY id",
            rusqlite::params![new_id, conversation_id, from_message_id],
        )?;
        tx.commit()?;

        self.get_conversation(new_id)
    }

    // ---- Search ------------------------------------------------------------

    /// Full-text search across all conversations via the FTS5 index. The
    /// index itself is kept in sync by triggers (insert / update / delete),
    /// so there is nothing to maintain here. Terms are ANDed and matched as
    /// prefixes ("ker" hits "kernel"); every term is double-quoted so user
    /// input can never inject FTS syntax. `limit` caps the result count,
    /// best matches first.
    pub fn search(&self, query: &str, limit: usize) -> Result<Vec<SearchHit>> {
        let fts_query = build_fts_query(query);
        if fts_query.is_empty() {
            return Ok(Vec::new());
        }
        let mut stmt = self.conn.prepare(
            "SELECT m.id, m.conversation_id, c.title, m.role,
                    snippet(messages_fts, 0, '', '', '…', 16), m.created_at
             FROM messages_fts
             JOIN messages m ON m.id = messages_fts.rowid
             JOIN conversations c ON c.id = m.conversation_id
             WHERE messages_fts MATCH ?1
             ORDER BY rank
             LIMIT ?2",
        )?;
        let rows = stmt.query_map(
            rusqlite::params![fts_query, limit as i64],
            |row| {
                Ok(SearchHit {
                    message_id: row.get(0)?,
                    conversation_id: row.get(1)?,
                    conversation_title: row.get(2)?,
                    role: row.get(3)?,
                    snippet: row.get(4)?,
                    created_at: row.get(5)?,
                })
            },
        )?;
        rows.collect::<std::result::Result<Vec<_>, _>>()
            .map_err(StoreError::from)
    }

    // ---- Settings ---------------------------------------------------------

    /// App-level defaults. A missing row (never configured) reads as empty.
    pub fn get_settings(&self) -> Result<Settings> {
        self.conn
            .query_row(
                "SELECT default_server_id, default_model_id, default_system_prompt
                 FROM settings WHERE id = 1",
                [],
                |row| {
                    Ok(Settings {
                        default_server_id: row.get(0)?,
                        default_model_id: row.get(1)?,
                        default_system_prompt: row.get(2)?,
                    })
                },
            )
            .or_else(|err| match err {
                rusqlite::Error::QueryReturnedNoRows => Ok(Settings::default()),
                other => Err(StoreError::Sqlite(other)),
            })
    }

    /// Sets (or clears with `None`) the app-wide default system prompt.
    /// The server/model defaults, if configured, are left untouched.
    pub fn set_default_system_prompt(&self, prompt: Option<&str>) -> Result<()> {
        self.conn.execute(
            "INSERT INTO settings (id, default_system_prompt) VALUES (1, ?1)
             ON CONFLICT(id) DO UPDATE SET default_system_prompt = ?1",
            rusqlite::params![prompt],
        )?;
        Ok(())
    }

    /// Sets the default server/model pair (upsert on the single settings row).
    pub fn set_default_model(
        &self,
        server_id: Option<i64>,
        model_id: Option<&str>,
    ) -> Result<()> {
        self.conn.execute(
            "INSERT INTO settings (id, default_server_id, default_model_id) VALUES (1, ?1, ?2)
             ON CONFLICT(id) DO UPDATE SET default_server_id = ?1, default_model_id = ?2",
            rusqlite::params![server_id, model_id],
        )?;
        Ok(())
    }

    /// Message ids belonging to a conversation, oldest first.
    pub fn message_ids(&self, conversation_id: i64) -> Result<Vec<i64>> {
        let mut stmt = self
            .conn
            .prepare("SELECT id FROM messages WHERE conversation_id = ?1 ORDER BY id")?;
        let rows = stmt.query_map([conversation_id], |row| row.get(0))?;
        rows.collect::<std::result::Result<Vec<_>, _>>()
            .map_err(StoreError::from)
    }

    /// Introspection: every table in the database, base and virtual alike.
    /// Used by diagnostics and tests to confirm the schema is in place.
    pub fn table_names(&self) -> Result<Vec<String>> {
        let mut stmt = self.conn.prepare(
            "SELECT name FROM sqlite_master WHERE type = 'table' ORDER BY name",
        )?;
        let rows = stmt.query_map([], |row| row.get::<_, String>(0))?;
        rows.collect::<std::result::Result<Vec<_>, _>>()
            .map_err(StoreError::from)
    }
}

fn row_to_conversation(row: &rusqlite::Row<'_>) -> rusqlite::Result<Conversation> {
    Ok(Conversation {
        id: row.get(0)?,
        title: row.get(1)?,
        server_id: row.get(2)?,
        model_id: row.get(3)?,
        mode: row.get(4)?,
        unrestricted: row.get::<_, i64>(5)? != 0,
        brainstorm_phase: row.get(6)?,
        agent_kind: row.get(7)?,
        project_path: row.get(8)?,
        system_prompt: row.get(9)?,
        temperature: row.get(10)?,
        context_len: row.get(11)?,
        thinking: row.get::<_, i64>(12)? != 0,
        created_at: row.get(13)?,
        updated_at: row.get(14)?,
    })
}

fn row_to_server(row: &rusqlite::Row<'_>) -> rusqlite::Result<Server> {
    Ok(Server {
        id: row.get(0)?,
        name: row.get(1)?,
        kind: row.get(2)?,
        base_url: row.get(3)?,
        api_key: row.get(4)?,
    })
}

fn row_to_mcp_server(row: &rusqlite::Row<'_>) -> rusqlite::Result<McpServer> {
    Ok(McpServer {
        id: row.get(0)?,
        name: row.get(1)?,
        kind: row.get(2)?,
        command: row.get(3)?,
        env_vars: row.get(4)?,
        url: row.get(5)?,
        api_key: row.get(6)?,
        oauth_access: row.get(7)?,
        oauth_refresh: row.get(8)?,
        oauth_expires_at: row.get(9)?,
        enabled: row.get::<_, i64>(10)? != 0,
        created_at: row.get(11)?,
    })
}

/// The two MCP server kinds the schema CHECK accepts. Validated before SQL
/// so a wrong kind surfaces as a clear error instead of a constraint one.
fn validate_mcp_kind(kind: &str) -> Result<()> {
    match kind {
        "local" | "remote" => Ok(()),
        other => Err(StoreError::UnknownKind(other.to_string())),
    }
}

fn row_to_skill(row: &rusqlite::Row<'_>) -> rusqlite::Result<Skill> {
    Ok(Skill {
        id: row.get(0)?,
        name: row.get(1)?,
        description: row.get(2)?,
        kind: row.get(3)?,
        enabled: row.get::<_, i64>(4)? != 0,
        path: row.get(5)?,
        size_bytes: row.get(6)?,
        created_at: row.get(7)?,
    })
}

fn row_to_allowed_rule(row: &rusqlite::Row<'_>) -> rusqlite::Result<AllowedRule> {
    Ok(AllowedRule {
        id: row.get(0)?,
        conversation_id: row.get(1)?,
        kind: row.get(2)?,
        pattern: row.get(3)?,
        created_at: row.get(4)?,
    })
}

fn row_to_message(row: &rusqlite::Row<'_>) -> rusqlite::Result<Message> {
    let images_json: String = row.get(5)?;
    let images = serde_json::from_str(&images_json).unwrap_or_default();
    Ok(Message {
        id: row.get(0)?,
        conversation_id: row.get(1)?,
        role: row.get(2)?,
        content: row.get(3)?,
        thinking: row.get(4)?,
        images,
        skill_name: row.get(6)?,
        created_at: row.get(7)?,
    })
}

fn row_to_variant(row: &rusqlite::Row<'_>) -> rusqlite::Result<MessageVariant> {
    Ok(MessageVariant {
        id: row.get(0)?,
        message_id: row.get(1)?,
        content: row.get(2)?,
        thinking: row.get(3)?,
        model_id: row.get(4)?,
        aborted: row.get(5)?,
        ordinal: row.get(6)?,
        visible: row.get(7)?,
    })
}

/// Variants of one message, oldest first. Takes a connection so both the
/// store and its transactions (unchecked_transaction derefs to Connection)
/// can read the ring.
fn variants_of(conn: &Connection, message_id: i64) -> Result<Vec<MessageVariant>> {
    let mut stmt = conn.prepare(&format!(
        "SELECT {MESSAGE_VARIANT_COLUMNS} FROM message_variants
         WHERE message_id = ?1 ORDER BY ordinal"
    ))?;
    let rows = stmt.query_map([message_id], row_to_variant)?;
    rows.collect::<std::result::Result<Vec<_>, _>>()
        .map_err(StoreError::from)
}

/// The conversation's last assistant message — the only anchor the variant
/// ring attaches to. `None` while the thread has no answer yet.
fn last_assistant_id(conn: &Connection, conversation_id: i64) -> Result<Option<i64>> {
    conn.query_row(
        "SELECT id FROM messages
         WHERE conversation_id = ?1 AND role = 'assistant'
         ORDER BY id DESC LIMIT 1",
        [conversation_id],
        |row| row.get(0),
    )
    .map(Some)
    .or_else(|err| match err {
        rusqlite::Error::QueryReturnedNoRows => Ok(None),
        other => Err(StoreError::from(other)),
    })
}

/// The ordinal the next variant of this anchor gets: one past the current
/// maximum, so the ring keeps append order.
fn next_ordinal(conn: &Connection, message_id: i64) -> Result<i64> {
    conn.query_row(
        "SELECT COALESCE(MAX(ordinal), 0) + 1 FROM message_variants WHERE message_id = ?1",
        [message_id],
        |row| row.get(0),
    )
    .map_err(StoreError::from)
}

/// The anchor row mirrors its visible variant — a plain `list_messages`
/// keeps serving exactly the displayed answer with zero new logic (issue
/// #43's context invariant). The FTS index follows by trigger.
fn mirror_anchor(conn: &Connection, message_id: i64) -> Result<()> {
    conn.execute(
        "UPDATE messages SET
             content  = (SELECT content  FROM message_variants WHERE message_id = ?1 AND visible = 1),
             thinking = (SELECT thinking FROM message_variants WHERE message_id = ?1 AND visible = 1)
         WHERE id = ?1",
        [message_id],
    )?;
    Ok(())
}

/// Derives a conversation title from the first user message: the first
/// non-empty line, truncated to 48 characters on a char boundary.
fn autotitle_from(raw: &str) -> String {
    const MAX: usize = 48;
    let first_line = raw
        .lines()
        .map(str::trim)
        .find(|line| !line.is_empty())
        .unwrap_or("New conversation");
    if first_line.chars().count() <= MAX {
        first_line.to_string()
    } else {
        let cut: String = first_line.chars().take(MAX - 1).collect();
        format!("{cut}…")
    }
}

/// Turns free text into a safe FTS5 query: every whitespace-separated term
/// is double-quoted (so punctuation can never inject FTS syntax) and made a
/// prefix match; terms are ANDed together.
fn build_fts_query(raw: &str) -> String {
    raw.split_whitespace()
        .filter(|term| !term.is_empty())
        .map(|term| format!("\"{}\"*", term.replace('"', "\"\"")))
        .collect::<Vec<_>>()
        .join(" AND ")
}
