//! The pure MCP snapshot helpers (v0.1.4, issues #80 and #82).
//!
//! Assumptions these tests encode:
//! - `hasMcpError` is true ONLY when at least one ENABLED server sits in
//!   the error state — the red-dot rule shared by the Settings icon and the
//!   MCPs tab label. A disabled server never lights them; a removed one has
//!   left the snapshot entirely, so it cannot.
//! - `startupConnecting` is true only while the startup pass holds a
//!   still-connecting server — false on completion (success included) and
//!   on an all-failed pass. This is the composer's "Starting MCPs…"
//!   condition; it never gates anything.
//! - `mcpStatusLine` is the one row's status text: Disabled beats
//!   everything, an enabled row reports its live entry ("Not connected"
//!   before the manager holds one), and the error text keeps the store's
//!   message readable.
//! - null snapshots (before the first pull resolves) answer false/neutral —
//!   no helper may invent state the backend never sent.

import { describe, expect, it } from "vitest";

import {
  hasMcpError,
  mcpStatusLine,
  startupConnecting,
} from "./mcp";
import type { McpServer, McpServerStatus, McpStatusSnapshot } from "@/types";

const entry = (overrides: Partial<McpServerStatus>): McpServerStatus => ({
  server_id: 1,
  name: "github",
  enabled: true,
  state: "connected",
  tool_count: 3,
  ...overrides,
});

const snapshot = (
  servers: McpServerStatus[],
  startup_connecting = false,
): McpStatusSnapshot => ({ servers, startup_connecting });

describe("hasMcpError (the red-dot rule)", () => {
  it("is false without a snapshot — before the first pull resolves", () => {
    expect(hasMcpError(null)).toBe(false);
  });

  it("is false with no servers at all", () => {
    expect(hasMcpError(snapshot([]))).toBe(false);
  });

  it("is true when an enabled server sits in the error state", () => {
    expect(
      hasMcpError(
        snapshot([
          entry({ server_id: 1, state: "connected" }),
          entry({ server_id: 2, state: "error", error: "spawn failed" }),
        ]),
      ),
    ).toBe(true);
  });

  it("never lights for a disabled server — disabling clears the dots", () => {
    expect(
      hasMcpError(snapshot([entry({ state: "error", enabled: false })])),
    ).toBe(false);
  });

  it("is false for connecting and connected states", () => {
    expect(
      hasMcpError(
        snapshot([
          entry({ state: "connecting" }),
          entry({ server_id: 2, state: "connected", tool_count: 0 }),
        ]),
      ),
    ).toBe(false);
  });
});

describe("startupConnecting (the composer placeholder condition)", () => {
  it("is false without a snapshot", () => {
    expect(startupConnecting(null)).toBe(false);
  });

  it("is true only while the startup flag AND a live connecting entry hold", () => {
    expect(
      startupConnecting(snapshot([entry({ state: "connecting" })], true)),
    ).toBe(true);
    expect(
      startupConnecting(
        snapshot(
          [entry({ state: "connected" }), entry({ server_id: 2, state: "connecting" })],
          true,
        ),
      ),
    ).toBe(true);
  });

  it("falls false the moment the pass completes — success included", () => {
    expect(
      startupConnecting(snapshot([entry({ state: "connected" })], true)),
    ).toBe(false);
  });

  it("falls false on an all-failed pass", () => {
    expect(
      startupConnecting(
        snapshot([entry({ state: "error", error: "boom" })], true),
      ),
    ).toBe(false);
  });

  it("is false when the startup flag never lit (a manual reconnect)", () => {
    expect(
      startupConnecting(snapshot([entry({ state: "connecting" })], false)),
    ).toBe(false);
  });
});

describe("mcpStatusLine (the MCPs tab row status)", () => {
  const server = (overrides: Partial<McpServer>): McpServer => ({
    id: 1,
    name: "github",
    kind: "remote",
    command: null,
    env_vars: null,
    url: "https://mcp.example.com",
    api_key: null,
    oauth_access: null,
    oauth_refresh: null,
    oauth_expires_at: null,
    enabled: true,
    created_at: 0,
    ...overrides,
  });

  it("a disabled server reads Disabled, whatever its entry says", () => {
    const line = mcpStatusLine(
      server({ enabled: false }),
      snapshot([entry({ state: "error", error: "boom" })]),
    );
    expect(line).toEqual({ text: "Disabled", error: false });
  });

  it("an enabled row without an entry reads Not connected", () => {
    expect(mcpStatusLine(server({ id: 9 }), snapshot([]))).toEqual({
      text: "Not connected",
      error: false,
    });
    expect(mcpStatusLine(server({ id: 9 }), null)).toEqual({
      text: "Not connected",
      error: false,
    });
  });

  it("a connecting row reads Connecting…", () => {
    expect(
      mcpStatusLine(server({ id: 1 }), snapshot([entry({ state: "connecting" })])),
    ).toEqual({ text: "Connecting…", error: false });
  });

  it("an error row carries the store's message and the destructive flag", () => {
    expect(
      mcpStatusLine(
        server({ id: 1 }),
        snapshot([entry({ state: "error", error: "spawn failed" })]),
      ),
    ).toEqual({ text: "Error · spawn failed", error: true });
  });

  it("an error entry without a message falls back to a neutral wording", () => {
    const line = mcpStatusLine(
      server({ id: 1 }),
      snapshot([entry({ state: "error", error: null })]),
    );
    expect(line.text).toBe("Error · connection failed");
    expect(line.error).toBe(true);
  });

  it("a connected row counts its tools, singular included", () => {
    expect(
      mcpStatusLine(
        server({ id: 1 }),
        snapshot([entry({ tool_count: 12 })]),
      ).text,
    ).toBe("Connected · 12 tools");
    expect(
      mcpStatusLine(server({ id: 1 }), snapshot([entry({ tool_count: 1 })]))
        .text,
    ).toBe("Connected · 1 tool");
    expect(
      mcpStatusLine(server({ id: 1 }), snapshot([entry({ tool_count: 0 })]))
        .text,
    ).toBe("Connected · 0 tools");
  });
});
