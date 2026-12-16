//! The composer's "Starting MCPs…" placeholder branch (v0.1.4, issue #82).
//!
//! Assumptions these tests encode:
//! - While the STARTUP pass holds a still-connecting server and the
//!   composer is otherwise idle (empty draft, no asks, no invoked skill),
//!   the placeholder reads "Starting MCPs…" — the top of the existing
//!   chain.
//! - The moment the pass completes — success OR all-failure — the normal
//!   placeholder returns ("Write a message…" in Natural, the agent variant
//!   in Agent mode). The helper derives purely from the snapshot.
//! - A non-empty draft suppresses the MCP placeholder in favor of nothing:
//!   the chain only shows on an empty composer.
//! - Nothing else changes: no send gate, no disabled input — the branch is
//!   purely cosmetic text (the send paths keep their own suites).

import { beforeAll, beforeEach, describe, expect, it, vi } from "vitest";
import { cleanup, fireEvent, render, screen } from "@testing-library/react";
import "@testing-library/jest-dom/vitest";

vi.mock("@tauri-apps/api/core", () => ({
  invoke: vi.fn(),
  Channel: class {},
}));

import { invoke } from "@tauri-apps/api/core";
import type { Conversation, McpStatusSnapshot } from "@/types";
import { ChatPane } from "./ChatPane";

const conversation = (overrides: Partial<Conversation> = {}): Conversation => ({
  id: 1,
  title: "Conversation 1",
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
  ...overrides,
});

const entry = (
  overrides: Partial<McpStatusSnapshot["servers"][number]>,
): McpStatusSnapshot["servers"][number] => ({
  server_id: 1,
  name: "github",
  enabled: true,
  state: "connecting",
  tool_count: 0,
  ...overrides,
});

const startingSnapshot = (): McpStatusSnapshot => ({
  servers: [entry({})],
  startup_connecting: true,
});

const doneSnapshot = (): McpStatusSnapshot => ({
  servers: [entry({ state: "connected", tool_count: 2 })],
  startup_connecting: false,
});

const allFailedSnapshot = (): McpStatusSnapshot => ({
  servers: [entry({ state: "error", error: "spawn failed" })],
  startup_connecting: false,
});

beforeEach(() => {
  cleanup();
  vi.mocked(invoke).mockReset();
  // Everything ChatPane loads on mount answers empty — the composer is the
  // subject here, not the data.
  vi.mocked(invoke).mockImplementation(async () => []);
});

// jsdom implements neither the scroll effect ChatPane runs on mount nor
// ShinyText's canvas measurement — both are rendering details this suite
// does not observe.
beforeAll(() => {
  Element.prototype.scrollTo = vi.fn();
  // The overloads union makes a direct mock type-check-assignable to no
  // single signature — cast the assignment.
  HTMLCanvasElement.prototype.getContext = vi.fn(
    () =>
      ({ measureText: () => ({ width: 0 }) }) as unknown as CanvasRenderingContext2D,
  ) as unknown as typeof HTMLCanvasElement.prototype.getContext;
});

const renderPane = (mcpSnapshot: McpStatusSnapshot | null, overrides: Partial<Conversation> = {}) =>
  render(
    <ChatPane
      conversation={conversation(overrides)}
      sidebarOpen
      onOpenSidebar={() => {}}
      detailsOpen={false}
      onOpenDetails={() => {}}
      onConversationsChanged={() => {}}
      onDelete={() => {}}
      onSelectConversation={() => {}}
      jumpTarget={null}
      onJumpHandled={() => {}}
      onStreamingChanged={() => {}}
      onErrorChanged={() => {}}
      mcpSnapshot={mcpSnapshot}
    />,
  );

describe("the Starting MCPs placeholder (issue #82)", () => {
  it("reads Starting MCPs… while the startup pass holds a connecting server", async () => {
    renderPane(startingSnapshot());
    expect(await screen.findByText("Starting MCPs…")).toBeInTheDocument();
    expect(screen.queryByText("Write a message…")).not.toBeInTheDocument();
  });

  it("falls back to Write a message… the moment the pass completes", async () => {
    const view = renderPane(startingSnapshot());
    expect(await screen.findByText("Starting MCPs…")).toBeInTheDocument();
    view.rerender(
      <ChatPane
        conversation={conversation()}
        sidebarOpen
        onOpenSidebar={() => {}}
        detailsOpen={false}
        onOpenDetails={() => {}}
        onConversationsChanged={() => {}}
        onDelete={() => {}}
        onSelectConversation={() => {}}
        jumpTarget={null}
        onJumpHandled={() => {}}
        onStreamingChanged={() => {}}
        onErrorChanged={() => {}}
        mcpSnapshot={doneSnapshot()}
      />,
    );
    expect(screen.queryByText("Starting MCPs…")).not.toBeInTheDocument();
    expect(screen.getByText("Write a message…")).toBeInTheDocument();
  });

  it("falls back on an all-failed pass too", () => {
    renderPane(allFailedSnapshot());
    expect(screen.queryByText("Starting MCPs…")).not.toBeInTheDocument();
    expect(screen.getByText("Write a message…")).toBeInTheDocument();
  });

  it("never shows without a connecting server (no snapshot at all)", () => {
    renderPane(null);
    expect(screen.queryByText("Starting MCPs…")).not.toBeInTheDocument();
    expect(screen.getByText("Write a message…")).toBeInTheDocument();
  });

  it("a non-empty draft suppresses the MCP placeholder", async () => {
    renderPane(startingSnapshot());
    expect(await screen.findByText("Starting MCPs…")).toBeInTheDocument();
    fireEvent.input(screen.getByRole("textbox", { name: "Message" }), {
      target: { textContent: "hello there" },
    });
    expect(screen.queryByText("Starting MCPs…")).not.toBeInTheDocument();
    expect(screen.queryByText("Write a message…")).not.toBeInTheDocument();
  });

  it("outranks the agent variant too, and hands back to it when done", async () => {
    const view = renderPane(startingSnapshot(), { mode: "agent" });
    expect(await screen.findByText("Starting MCPs…")).toBeInTheDocument();
    view.rerender(
      <ChatPane
        conversation={conversation({ mode: "agent" })}
        sidebarOpen
        onOpenSidebar={() => {}}
        detailsOpen={false}
        onOpenDetails={() => {}}
        onConversationsChanged={() => {}}
        onDelete={() => {}}
        onSelectConversation={() => {}}
        jumpTarget={null}
        onJumpHandled={() => {}}
        onStreamingChanged={() => {}}
        onErrorChanged={() => {}}
        mcpSnapshot={doneSnapshot()}
      />,
    );
    expect(screen.queryByText("Starting MCPs…")).not.toBeInTheDocument();
    expect(screen.getByText("Describe the task for the agent…")).toBeInTheDocument();
  });
});
