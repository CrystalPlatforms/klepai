// The frontend's one MCP surface (v0.1.4, issues #80–#82): thin invoke
// wrappers around the backend's MCP command family plus the pure snapshot
// helpers the red dots (Settings icon, MCPs tab) and the composer
// placeholder derive from. Components never invoke an MCP command directly
// and never re-derive error/connecting state from a snapshot — this module
// decides.

import { invoke } from "@tauri-apps/api/core";

import type { McpServer, McpStatusSnapshot } from "@/types";

/** The global Tauri event carrying the full status snapshot on every state
 * flip — the Rust side's `mcp::STATUS_EVENT`. */
export const MCP_STATUS_EVENT = "mcp-status-changed";

/** Everything an add or edit writes — the row's identity (`id`) lives apart
 * so the same shape serves both `add_mcp_server` and `update_mcp_server`. */
export interface McpServerInput {
  name: string;
  kind: "local" | "remote";
  /** `local` only: the command line Klepai spawns. */
  command: string | null;
  /** `local` only: `KEY=value` lines, one pair per line. */
  env_vars: string | null;
  /** `remote` only: the streamable-HTTP endpoint. */
  url: string | null;
  /** `remote` only: sent as the Bearer header when present. */
  api_key: string | null;
}

// ---- Command wrappers (the BE-3 surface) ------------------------------------

export async function listMcpServers(): Promise<McpServer[]> {
  return invoke<McpServer[]>("list_mcp_servers");
}

/** Creates the row. New servers start disabled — they connect when the user
 * enables them, never on add. Rejects with the store's validation error
 * (empty name, duplicate name, malformed env line) — callers surface it. */
export async function addMcpServer(input: McpServerInput): Promise<McpServer> {
  return invoke<McpServer>("add_mcp_server", {
    name: input.name,
    kind: input.kind,
    command: input.command,
    envVars: input.env_vars,
    url: input.url,
    apiKey: input.api_key,
  });
}

/** Rewrites every editable field; the backend reconnects an enabled server
 * with the fresh values. Rejects with the store's validation error. */
export async function updateMcpServer(
  id: number,
  input: McpServerInput,
): Promise<McpServer> {
  return invoke<McpServer>("update_mcp_server", {
    id,
    name: input.name,
    kind: input.kind,
    command: input.command,
    envVars: input.env_vars,
    url: input.url,
    apiKey: input.api_key,
  });
}

export async function deleteMcpServer(id: number): Promise<void> {
  await invoke("delete_mcp_server", { id });
}

/** Flips the enable toggle; the backend connects on enable and disconnects
 * on disable (which clears the server's red-dot state with it). */
export async function setMcpServerEnabled(
  id: number,
  enabled: boolean,
): Promise<McpServer> {
  return invoke<McpServer>("set_mcp_server_enabled", { id, enabled });
}

/** The full status snapshot — an initial pull for App, which then rides the
 * `mcp-status-changed` events. */
export async function mcpStatus(): Promise<McpStatusSnapshot> {
  return invoke<McpStatusSnapshot>("mcp_status");
}

/** Manual retry: the server flips back through `connecting` and lands on
 * connected or error within the connect budget. Unlike the CRUD commands
 * the failure propagates — but the row already shows it through the status
 * event, so callers only log. */
export async function mcpReconnect(serverId: number): Promise<void> {
  await invoke("mcp_reconnect", { serverId });
}

/** Runs the OAuth sign-in (system browser, loopback callback, token
 * exchange); resolves with the refreshed row once the tokens are stored and
 * the reconnect attempt started. */
export async function mcpSignIn(serverId: number): Promise<McpServer> {
  return invoke<McpServer>("mcp_sign_in", { serverId });
}

// ---- Pure snapshot helpers ---------------------------------------------------

/** True only when at least one ENABLED server sits in the error state — the
 * red-dot rule shared by the Settings icon and the MCPs tab label. A
 * disabled server never lights them; a removed one has left the snapshot
 * entirely, so it cannot. Dots clear automatically as the snapshot flips. */
export function hasMcpError(snapshot: McpStatusSnapshot | null): boolean {
  if (!snapshot) return false;
  return snapshot.servers.some((server) => server.enabled && server.state === "error");
}

/** True only while the STARTUP pass holds at least one still-connecting
 * server — the composer's "Starting MCPs…" placeholder derives from this.
 * The Rust flag is already AND-ed with a live connecting entry; re-checking
 * the entries keeps the helper honest against any snapshot. The moment the
 * pass completes — failures included — this falls false and the normal
 * placeholder returns. */
export function startupConnecting(snapshot: McpStatusSnapshot | null): boolean {
  if (!snapshot || !snapshot.startup_connecting) return false;
  return snapshot.servers.some((server) => server.state === "connecting");
}

/** One row's status line in the MCPs tab (issue #81): the text plus whether
 * it reads as an error (the destructive color). A disabled server is simply
 * "Disabled"; an enabled one reports its live state from the snapshot, and
 * "Not connected" before the manager holds an entry for it. Follows the
 * `mcp-status-changed` updates for free — the snapshot prop is the live one. */
export interface McpRowStatus {
  text: string;
  error: boolean;
}

export function mcpStatusLine(
  server: Pick<McpServer, "id" | "enabled">,
  snapshot: McpStatusSnapshot | null,
): McpRowStatus {
  if (!server.enabled) return { text: "Disabled", error: false };
  const entry = snapshot?.servers.find((candidate) => candidate.server_id === server.id);
  if (!entry) return { text: "Not connected", error: false };
  if (entry.state === "connecting") return { text: "Connecting…", error: false };
  if (entry.state === "error") {
    return { text: `Error · ${entry.error ?? "connection failed"}`, error: true };
  }
  return {
    text:
      entry.tool_count === 1
        ? "Connected · 1 tool"
        : `Connected · ${entry.tool_count} tools`,
    error: false,
  };
}
