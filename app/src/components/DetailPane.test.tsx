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
import { cleanup, render, screen } from "@testing-library/react";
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
