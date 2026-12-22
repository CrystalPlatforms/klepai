//! The Details Mode picker's Brainstorm option (v0.1.3, issue #74).
//!
//! Assumptions these tests encode:
//! - The closed trigger mirrors the phase exactly like the composer button:
//!   `Brainstorm: <Phase>` mid-pipeline, plain `Brainstorm` before it starts
//!   (null phase), via the shared `brainstormLabel` helper.
//! - An active Brainstorm picker renders the blue accent — regardless of
//!   the phase. Unrestricted is no longer a picker option (v0.1.3 PO fix):
//!   the gate-less behavior lives on the composer's red switch, so no
//!   picker mode carries the destructive red anymore.
//! - Brainstorm stays available to BOTH brain classes (issue #42 hides only
//!   Natural for CLI brains): a Claude Code conversation's trigger mirrors
//!   the phase the same way.
//! - Selecting Brainstorm from the open list, the four-vs-three option
//!   counts and the sync between both surfaces need the Radix dropdown
//!   opened — jsdom has no pointer-capture path for that, so the open-list
//!   behavior is verified by the HITL script (plans/betas/v0.1.3.md steps
//!   12–13) rather than forced here.

import { beforeEach, describe, expect, it, vi } from "vitest";
import { cleanup, fireEvent, render, screen } from "@testing-library/react";
import "@testing-library/jest-dom/vitest";

import { invoke } from "@tauri-apps/api/core";

import type { Conversation } from "@/types";
import { DetailPane } from "./DetailPane";

vi.mock("@tauri-apps/api/core", () => ({ invoke: vi.fn() }));

const conversation = (overrides: Partial<Conversation>): Conversation => ({
  id: 1,
  title: "Conversation 1",
  server_id: null,
  model_id: null,
  mode: "brainstorm",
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

beforeEach(() => {
  cleanup();
  vi.mocked(invoke).mockReset();
  // DetailPane loads the server list + settings on mount; empty defaults
  // keep the other pickers inert.
  vi.mocked(invoke).mockImplementation(async (command: string) => {
    if (command === "list_servers") return [];
    if (command === "get_settings") {
      return { default_server_id: null, default_model_id: null, default_system_prompt: null };
    }
    return null;
  });
});

const renderDetails = (conversation: Conversation) =>
  render(
    <DetailPane
      conversation={conversation}
      open
      onClose={() => {}}
      onConversationsChanged={() => {}}
    />,
  );

describe("the Mode trigger's Brainstorm label (issue #74)", () => {
  it("mirrors the phase mid-pipeline", () => {
    renderDetails(conversation({ mode: "brainstorm", brainstorm_phase: "carve" }));
    const trigger = screen.getByRole("combobox", { name: "Mode" });
    expect(trigger).toHaveTextContent("Brainstorm: Carve");
  });

  it("reads plain Brainstorm before the pipeline starts", () => {
    renderDetails(conversation({ mode: "brainstorm", brainstorm_phase: null }));
    expect(screen.getByRole("combobox", { name: "Mode" })).toHaveTextContent("Brainstorm");
  });

  it("mirrors the phase for a CLI brain too — Brainstorm is not server-only", () => {
    renderDetails(
      conversation({ mode: "brainstorm", brainstorm_phase: "ship", agent_kind: "claude_code" }),
    );
    expect(screen.getByRole("combobox", { name: "Mode" })).toHaveTextContent("Brainstorm: Ship");
  });

  it("keeps the other modes' labels untouched", () => {
    renderDetails(conversation({ mode: "agent", brainstorm_phase: null }));
    expect(screen.getByRole("combobox", { name: "Mode" })).toHaveTextContent("Agent");
  });
});

describe("the Mode trigger's Brainstorm accent (issue #74)", () => {
  it("renders blue while Brainstorm is active — phase or not", () => {
    renderDetails(conversation({ mode: "brainstorm", brainstorm_phase: "carve" }));
    expect(screen.getByRole("combobox", { name: "Mode" })).toHaveClass("text-blue-500");
  });

  it("stays blue with no phase running", () => {
    renderDetails(conversation({ mode: "brainstorm", brainstorm_phase: null }));
    expect(screen.getByRole("combobox", { name: "Mode" })).toHaveClass("text-blue-500");
  });

  it("keeps Agent free of the blue accent", () => {
    renderDetails(conversation({ mode: "agent", brainstorm_phase: null }));
    expect(screen.getByRole("combobox", { name: "Mode" })).not.toHaveClass("text-blue-500");
  });

  it("carries no red accent on any picker mode — Unrestricted left the picker (v0.1.3 PO fix)", () => {
    // The gate-less behavior is the composer's red switch now; the picker
    // offers Natural, Agent and Brainstorm only, and none of them — not
    // even Brainstorm's blue — picks up the destructive family.
    for (const mode of ["natural", "agent", "brainstorm"] as const) {
      const { unmount } = renderDetails(conversation({ mode, brainstorm_phase: null }));
      expect(screen.getByRole("combobox", { name: "Mode" })).not.toHaveClass("text-destructive");
      unmount();
    }
  });
});

// --- The Settings/Terminal tabs (issue #84) ------------------------------------
//
// Assumptions these tests encode:
// - The pane carries two tabs, Settings first (default) — the conversation
//   rows stay where they were; the terminal is opt-in.
// - Activating Terminal shows the terminal surface (the xterm host) and
//   hides the settings body — the settings stay MOUNTED (hidden), matching
//   the pane's own stay-mounted idiom.
// - Switching back to Settings keeps the terminal mounted-but-hidden: a
//   tab flip never kills the user's shell. Only unmounting the whole pane
//   would, and the pane itself never unmounts.

vi.mock("@tauri-apps/api/event", () => ({
  listen: vi.fn(async () => async () => {}),
}));

const { FakeTerminal, FakeFitAddon } = vi.hoisted(() => {
  class FakeTerminal {
    open() {}
    loadAddon() {}
    write() {}
    onData() {
      return { dispose() {} };
    }
    focus() {}
    dispose() {}
  }
  class FakeFitAddon {
    fit() {}
    proposeDimensions() {
      return { cols: 80, rows: 24 };
    }
  }
  return { FakeTerminal, FakeFitAddon };
});

vi.mock("@xterm/xterm", () => ({ Terminal: FakeTerminal }));
vi.mock("@xterm/addon-fit", () => ({ FitAddon: FakeFitAddon }));

describe("the Details pane's Settings/Terminal tabs (issue #84)", () => {
  it("opens on Settings with a Terminal tab offered", () => {
    renderDetails(conversation({ mode: "agent", brainstorm_phase: null }));
    expect(screen.getByRole("tab", { name: "Settings" })).toHaveAttribute("aria-selected", "true");
    expect(screen.getByRole("tab", { name: "Terminal" })).toHaveAttribute("aria-selected", "false");
    // The settings body is the visible one.
    expect(screen.getByText("Mode")).toBeVisible();
  });

  it("activating Terminal shows the terminal surface and hides the settings body", async () => {
    renderDetails(conversation({ mode: "agent", brainstorm_phase: null }));
    await fireEvent.click(screen.getByRole("tab", { name: "Terminal" }));

    expect(screen.getByRole("tab", { name: "Terminal" })).toHaveAttribute("aria-selected", "true");
    expect(screen.getByLabelText("Terminal session")).toBeInTheDocument();
    // jsdom loads no Tailwind CSS, so "hidden" has no computed visibility
    // effect here — the class on the settings body IS the hiding mechanism
    // (the pixel truth is a HITL step).
    expect(screen.getByText("Mode").closest('[class*="overflow-y-auto"]')).toHaveClass("hidden");
  });

  it("switching back to Settings keeps the terminal mounted but hidden", async () => {
    renderDetails(conversation({ mode: "agent", brainstorm_phase: null }));
    await fireEvent.click(screen.getByRole("tab", { name: "Terminal" }));
    await fireEvent.click(screen.getByRole("tab", { name: "Settings" }));

    expect(screen.getByRole("tab", { name: "Settings" })).toHaveAttribute("aria-selected", "true");
    // Still in the document — the shell did not die with the tab flip. And
    // some ancestor carries `hidden` (jsdom loads no Tailwind, so the class
    // IS the hiding mechanism; the pixel truth is a HITL step).
    expect(screen.getByLabelText("Terminal session")).toBeInTheDocument();
    const host = screen.getByLabelText("Terminal session");
    const hasHiddenAncestor = (node: Element | null): boolean =>
      node === null ? false : node.classList.contains("hidden") || hasHiddenAncestor(node.parentElement);
    expect(hasHiddenAncestor(host)).toBe(true);
  });
});
