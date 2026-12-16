//! The shared conversation-mode switch (issues #64/#65; three-way since
//! the v0.1.3 PO fix — Unrestricted is no longer a mode, it is the
//! per-conversation switch persisted by `applyUnrestrictedSwitch`).
//!
//! Assumptions these tests encode:
//! - The composer cycle walks Natural → Agent → Brainstorm → Natural. CLI
//!   brains (no Natural, issue #42) cycle Agent → Brainstorm → Agent. Any
//!   unknown value — the dead `unrestricted` mode string included — cycles
//!   to Agent, exactly like the old toggle treated every non-agent value.
//! - The Brainstorm label mirrors the pipeline phase: plain `Brainstorm`
//!   before it starts (null or stale phase), `Brainstorm: <Phase>` while it
//!   runs; non-Brainstorm modes ignore the phase entirely.
//! - `applyModeSwitch` persists through the `set_conversation_mode` invoke
//!   and reports whether it landed. An unknown mode never reaches invoke;
//!   a refused invoke is reported as a failed switch (false), not thrown —
//!   the conversation simply keeps its current mode.
//! - `applyUnrestrictedSwitch` is the switch's one persist path (v0.1.3 PO
//!   fix): the flip to OFF goes straight through — the warning dialog is
//!   the caller's decision — and a refused write reads back as false.

import { beforeEach, describe, expect, it, vi } from "vitest";

import { invoke } from "@tauri-apps/api/core";

import { applyModeSwitch, applyUnrestrictedSwitch, brainstormLabel, nextMode } from "./mode";

vi.mock("@tauri-apps/api/core", () => ({ invoke: vi.fn() }));

describe("nextMode — the three-way composer cycle (issue #64)", () => {
  it("walks Natural → Agent → Brainstorm → Natural", () => {
    expect(nextMode("natural")).toBe("agent");
    expect(nextMode("agent")).toBe("brainstorm");
    expect(nextMode("brainstorm")).toBe("natural");
  });

  it("cycles Agent → Brainstorm → Agent on a CLI brain — never Natural", () => {
    // Issue #42: Natural is a server-brain mode; a CLI brain's cycle skips
    // it but still reaches Brainstorm.
    expect(nextMode("agent", false)).toBe("brainstorm");
    expect(nextMode("brainstorm", false)).toBe("agent");
    expect(nextMode("natural", false)).toBe("agent");
  });

  it("cycles any unknown value to Agent, like the old toggle", () => {
    expect(nextMode("")).toBe("agent");
    expect(nextMode("whatever")).toBe("agent");
    // The dead v0.1.2 mode value is no longer special: a database row that
    // still said `unrestricted` is migrated to agent + switch, and a stale
    // copy landing here simply cycles back into Agent.
    expect(nextMode("unrestricted")).toBe("agent");
  });
});

describe("brainstormLabel — the phase-mirroring label (issue #72)", () => {
  it("reads plain Brainstorm before the pipeline starts", () => {
    expect(brainstormLabel("brainstorm", null)).toBe("Brainstorm");
    expect(brainstormLabel("brainstorm", undefined)).toBe("Brainstorm");
  });

  it("appends the phase while the pipeline runs", () => {
    expect(brainstormLabel("brainstorm", "ask")).toBe("Brainstorm: Ask");
    expect(brainstormLabel("brainstorm", "blueprint")).toBe("Brainstorm: Blueprint");
    expect(brainstormLabel("brainstorm", "carve")).toBe("Brainstorm: Carve");
    expect(brainstormLabel("brainstorm", "dispatch")).toBe("Brainstorm: Dispatch");
    expect(brainstormLabel("brainstorm", "tdd")).toBe("Brainstorm: TDD");
    expect(brainstormLabel("brainstorm", "ship")).toBe("Brainstorm: Ship");
  });

  it("reads a stale or unknown phase as no phase at all", () => {
    expect(brainstormLabel("brainstorm", "stale")).toBe("Brainstorm");
    expect(brainstormLabel("brainstorm", "done")).toBe("Brainstorm");
  });

  it("ignores the phase for non-Brainstorm modes", () => {
    expect(brainstormLabel("natural", null)).toBe("Natural");
    expect(brainstormLabel("agent", "carve")).toBe("Agent");
  });

  it("passes an unknown mode value through untouched", () => {
    expect(brainstormLabel("whatever", null)).toBe("whatever");
  });
});

describe("applyModeSwitch — the one persist path", () => {
  beforeEach(() => {
    vi.mocked(invoke).mockReset();
  });

  it("persists through set_conversation_mode and reports success", async () => {
    vi.mocked(invoke).mockResolvedValueOnce(null);
    await expect(applyModeSwitch(7, "brainstorm")).resolves.toBe(true);
    expect(invoke).toHaveBeenCalledWith("set_conversation_mode", {
      id: 7,
      mode: "brainstorm",
    });
  });

  it("never invokes with an unknown mode — the dead `unrestricted` value included", async () => {
    // Unrestricted stopped being a mode (v0.1.3 PO fix): the guard refuses
    // it before invoke, exactly like any other unknown string.
    await expect(applyModeSwitch(7, "gibberish")).resolves.toBe(false);
    await expect(applyModeSwitch(7, "unrestricted")).resolves.toBe(false);
    expect(invoke).not.toHaveBeenCalled();
  });

  it("reports a refused switch as a failed one, not a throw", async () => {
    // e.g. Natural picked for a CLI brain — the backend refuses, the
    // conversation keeps its mode.
    vi.mocked(invoke).mockRejectedValueOnce("refused");
    await expect(applyModeSwitch(7, "natural")).resolves.toBe(false);
  });
});

describe("applyUnrestrictedSwitch — the per-conversation switch (v0.1.3 PO fix)", () => {
  beforeEach(() => {
    vi.mocked(invoke).mockReset();
  });

  it("persists the flip ON through set_conversation_unrestricted and reports success", async () => {
    vi.mocked(invoke).mockResolvedValueOnce(null);
    await expect(applyUnrestrictedSwitch(7, true)).resolves.toBe(true);
    expect(invoke).toHaveBeenCalledWith("set_conversation_unrestricted", {
      id: 7,
      unrestricted: true,
    });
  });

  it("turning the switch OFF goes straight through — no gate in the helper", async () => {
    // The warning dialog (issue #66) gates the flip to ON and lives with
    // the caller; the helper itself only writes.
    vi.mocked(invoke).mockResolvedValueOnce(null);
    await expect(applyUnrestrictedSwitch(7, false)).resolves.toBe(true);
    expect(invoke).toHaveBeenCalledWith("set_conversation_unrestricted", {
      id: 7,
      unrestricted: false,
    });
  });

  it("reports a refused flip as a failed one, not a throw", async () => {
    vi.mocked(invoke).mockRejectedValueOnce("refused");
    await expect(applyUnrestrictedSwitch(7, true)).resolves.toBe(false);
  });
});
