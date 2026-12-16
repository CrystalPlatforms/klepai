//! Sidebar conversation-card statuses (issues #21, #23 and v0.1.1 #56) and
//! the Settings icon's MCP red dot (v0.1.4, issue #80).
//!
//! Assumptions these tests encode:
//! - A conversation with a pending permission ask shows the blue needs-input
//!   status (v0.1.1, issue #56) — including when ANOTHER conversation is the
//!   one open in the thread: the status rides the global lifecycle events,
//!   not the open thread.
//! - Rank on the card: error mark > needs input > working dot.
//! - A conversation that merely finished leaves no trace: idle looks idle.
//! - The needs-input status is pure UI: the component takes no settings
//!   input and consults no toggle, so it renders with notifications off
//!   (the toggle lives entirely in the delivery layer, issue #50).
//! - The MCP red dot (issue #80) lights exactly when an ENABLED server sits
//!   in the error state of the snapshot prop — the same `hasMcpError` rule
//!   the MCPs tab label uses — and clears the moment the snapshot flips.
//!   With no servers (or no snapshot) the header renders byte-identically
//!   to the pre-v0.1.4 one: no dot element at all.

import { beforeEach, describe, expect, it } from "vitest";
import { cleanup, render, screen } from "@testing-library/react";
import "@testing-library/jest-dom/vitest";

import type { Conversation, McpStatusSnapshot } from "@/types";
import { Sidebar } from "./Sidebar";

const conversation = (id: number): Conversation => ({
  id,
  title: `Conversation ${id}`,
  server_id: null,
  model_id: null,
  mode: "chat",
  unrestricted: false,
  brainstorm_phase: null,
  agent_kind: null,
  project_path: null,
  system_prompt: null,
  temperature: null,
  context_len: null,
  thinking: false,
  created_at: 0,
  updated_at: 0,
});

const ids = (...members: number[]) => new Set(members);

const mcpEntry = (
  overrides: Partial<McpStatusSnapshot["servers"][number]>,
): McpStatusSnapshot["servers"][number] => ({
  server_id: 1,
  name: "github",
  enabled: true,
  state: "connected",
  tool_count: 2,
  ...overrides,
});

const renderSidebar = (props: {
  selectedId?: number;
  streamingIds?: Set<number>;
  errorIds?: Set<number>;
  needsInputIds?: Set<number>;
  mcpSnapshot?: McpStatusSnapshot | null;
}) =>
  render(
    <Sidebar
      conversations={[conversation(1), conversation(2)]}
      selectedId={props.selectedId ?? null}
      streamingIds={props.streamingIds ?? new Set()}
      errorIds={props.errorIds ?? new Set()}
      needsInputIds={props.needsInputIds ?? new Set()}
      open
      onSelect={() => {}}
      onCreate={() => {}}
      onRename={() => {}}
      onDelete={() => {}}
      onClose={() => {}}
      onOpenSettings={() => {}}
      onJumpTo={() => {}}
      mcpSnapshot={props.mcpSnapshot}
    />,
  );

beforeEach(() => {
  cleanup();
});

describe("the needs-input card status (issue #56)", () => {
  it("marks a conversation waiting on a permission ask in blue", () => {
    renderSidebar({ needsInputIds: ids(1) });
    expect(screen.getByText("Needs input")).toBeInTheDocument();
    expect(screen.getByTitle("Waiting for your decision")).toHaveClass("text-blue-500");
  });

  it("shows the status even when another conversation is open", () => {
    renderSidebar({ selectedId: 2, needsInputIds: ids(1) });
    expect(screen.getByText("Needs input")).toBeInTheDocument();
  });

  it("outranks the working dot", () => {
    renderSidebar({ streamingIds: ids(1), needsInputIds: ids(1) });
    expect(screen.getByText("Needs input")).toBeInTheDocument();
    expect(screen.queryByText("Working…")).not.toBeInTheDocument();
  });

  it("yields to the error mark", () => {
    renderSidebar({ errorIds: ids(1), needsInputIds: ids(1) });
    expect(screen.getByText("Error")).toBeInTheDocument();
    expect(screen.queryByText("Needs input")).not.toBeInTheDocument();
  });

  it("clears once the permission is resolved", () => {
    const view = renderSidebar({ needsInputIds: ids(1) });
    expect(screen.getByText("Needs input")).toBeInTheDocument();
    view.rerender(
      <Sidebar
        conversations={[conversation(1), conversation(2)]}
        selectedId={null}
        streamingIds={new Set()}
        errorIds={new Set()}
        needsInputIds={new Set()}
        open
        onSelect={() => {}}
        onCreate={() => {}}
        onRename={() => {}}
        onDelete={() => {}}
        onClose={() => {}}
        onOpenSettings={() => {}}
        onJumpTo={() => {}}
      />,
    );
    expect(screen.queryByText("Needs input")).not.toBeInTheDocument();
  });
});

describe("the other card statuses stay as they were", () => {
  it("a finished (idle) conversation changes nothing on the card", () => {
    renderSidebar({});
    expect(screen.queryByText("Needs input")).not.toBeInTheDocument();
    expect(screen.queryByText("Working…")).not.toBeInTheDocument();
    expect(screen.queryByText("Error")).not.toBeInTheDocument();
  });

  it("a running conversation keeps the working dot", () => {
    renderSidebar({ streamingIds: ids(2) });
    expect(screen.getByText("Working…")).toBeInTheDocument();
    expect(screen.queryByText("Needs input")).not.toBeInTheDocument();
  });

  it("a failed conversation keeps the error mark", () => {
    renderSidebar({ errorIds: ids(2) });
    expect(screen.getByText("Error")).toBeInTheDocument();
    expect(screen.queryByText("Needs input")).not.toBeInTheDocument();
  });
});

describe("the Settings icon's MCP red dot (issue #80)", () => {
  it("lights exactly when an enabled server sits in the error state", () => {
    renderSidebar({
      mcpSnapshot: {
        servers: [
          mcpEntry({ server_id: 1, state: "connected" }),
          mcpEntry({ server_id: 2, state: "error", error: "spawn failed" }),
        ],
        startup_connecting: false,
      },
    });
    expect(screen.getByTitle("An MCP server failed to connect")).toBeInTheDocument();
  });

  it("never lights for a disabled server — disabling clears the dot", () => {
    renderSidebar({
      mcpSnapshot: {
        servers: [mcpEntry({ state: "error", enabled: false })],
        startup_connecting: false,
      },
    });
    expect(screen.queryByTitle("An MCP server failed to connect")).not.toBeInTheDocument();
  });

  it("is absent on a clean snapshot — the header stays as it was", () => {
    renderSidebar({
      mcpSnapshot: {
        servers: [
          mcpEntry({ state: "connecting" }),
          mcpEntry({ server_id: 2, state: "connected" }),
        ],
        startup_connecting: true,
      },
    });
    expect(screen.queryByTitle("An MCP server failed to connect")).not.toBeInTheDocument();
    expect(screen.getByTitle("Settings")).toBeInTheDocument();
  });

  it("clears the moment the snapshot flips to healthy", () => {
    const view = renderSidebar({
      mcpSnapshot: {
        servers: [mcpEntry({ state: "error", error: "boom" })],
        startup_connecting: false,
      },
    });
    expect(screen.getByTitle("An MCP server failed to connect")).toBeInTheDocument();
    view.rerender(
      <Sidebar
        conversations={[conversation(1), conversation(2)]}
        selectedId={null}
        streamingIds={new Set()}
        errorIds={new Set()}
        needsInputIds={new Set()}
        open
        onSelect={() => {}}
        onCreate={() => {}}
        onRename={() => {}}
        onDelete={() => {}}
        onClose={() => {}}
        onOpenSettings={() => {}}
        onJumpTo={() => {}}
        mcpSnapshot={{
          servers: [mcpEntry({ state: "connected" })],
          startup_connecting: false,
        }}
      />,
    );
    expect(screen.queryByTitle("An MCP server failed to connect")).not.toBeInTheDocument();
  });
});
