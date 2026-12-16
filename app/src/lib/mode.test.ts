//! The shared conversation-mode switch (issues #64/#65/#66; four-way since
//! v0.1.3, issue #72).
//!
//! Assumptions these tests encode:
//! - The composer cycle walks Natural → Agent → Unrestricted → Brainstorm →
//!   Natural. CLI brains (no Natural, issue #42) cycle Agent → Unrestricted
//!   → Brainstorm → Agent. Any unknown value cycles to Agent, exactly like
//!   the old toggle treated every non-agent value.
//! - The Brainstorm label mirrors the pipeline phase: plain `Brainstorm`
//!   before it starts (null or stale phase), `Brainstorm: <Phase>` while it
//!   runs; non-Brainstorm modes ignore the phase entirely.
//! - Every entry INTO Unrestricted stops at the warning gate until "don't
//!   show again" is set; Natural, Agent and Brainstorm — and so every
//!   switch AWAY from Unrestricted — go through at once, never asking.
//! - `applyModeSwitch` persists through the `set_conversation_mode` invoke
//!   and reports whether it landed. An unknown mode never reaches invoke;
//!   a refused invoke is reported as a failed switch (false), not thrown —
//!   the conversation simply keeps its current mode.

import { beforeEach, describe, expect, it, vi } from "vitest";

import { invoke } from "@tauri-apps/api/core";

import { applyModeSwitch, brainstormLabel, nextMode, planModeSwitch } from "./mode";
import { setUnrestrictedWarningDismissed } from "./settings";

vi.mock("@tauri-apps/api/core", () => ({ invoke: vi.fn() }));

describe("nextMode — the four-way composer cycle (issues #64/#72)", () => {
  it("walks Natural → Agent → Unrestricted → Brainstorm → Natural", () => {
    expect(nextMode("natural")).toBe("agent");
    expect(nextMode("agent")).toBe("unrestricted");
    expect(nextMode("unrestricted")).toBe("brainstorm");
    expect(nextMode("brainstorm")).toBe("natural");
  });

  it("cycles Agent → Unrestricted → Brainstorm → Agent on a CLI brain — never Natural", () => {
    // Issue #42: Natural is a server-brain mode; a CLI brain's cycle skips
    // it but still reaches Brainstorm.
    expect(nextMode("agent", false)).toBe("unrestricted");
    expect(nextMode("unrestricted", false)).toBe("brainstorm");
    expect(nextMode("brainstorm", false)).toBe("agent");
    expect(nextMode("natural", false)).toBe("agent");
  });

  it("cycles any unknown value to Agent, like the old toggle", () => {
    expect(nextMode("")).toBe("agent");
    expect(nextMode("whatever")).toBe("agent");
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
    expect(brainstormLabel("unrestricted", "tdd")).toBe("Unrestricted");
  });

  it("passes an unknown mode value through untouched", () => {
    expect(brainstormLabel("whatever", null)).toBe("whatever");
  });
});

describe("planModeSwitch — the warning gate (issue #66)", () => {
  beforeEach(() => {
    window.localStorage.clear();
  });

  it("stops an entry into Unrestricted at the dialog while the warning stands", () => {
    expect(planModeSwitch("unrestricted")).toBe("confirm");
  });

  it("applies directly once don't-show-again is set", () => {
    setUnrestrictedWarningDismissed(true);
    expect(planModeSwitch("unrestricted")).toBe("apply");
  });

  it("never gates Natural, Agent or Brainstorm — leaving Unrestricted asks nothing", () => {
    // The dismissal is deliberately unset: only the Unrestricted direction
    // ever stops, from either surface. Brainstorm needs no gate (v0.1.3) —
    // only Unrestricted keeps one.
    expect(planModeSwitch("natural")).toBe("apply");
    expect(planModeSwitch("agent")).toBe("apply");
    expect(planModeSwitch("brainstorm")).toBe("apply");
  });
});

describe("applyModeSwitch — the one persist path", () => {
  beforeEach(() => {
    vi.mocked(invoke).mockReset();
  });

  it("persists through set_conversation_mode and reports success", async () => {
    vi.mocked(invoke).mockResolvedValueOnce(null);
    await expect(applyModeSwitch(7, "unrestricted")).resolves.toBe(true);
    expect(invoke).toHaveBeenCalledWith("set_conversation_mode", {
      id: 7,
      mode: "unrestricted",
    });
  });

  it("never invokes with an unknown mode", async () => {
    await expect(applyModeSwitch(7, "gibberish")).resolves.toBe(false);
    expect(invoke).not.toHaveBeenCalled();
  });

  it("reports a refused switch as a failed one, not a throw", async () => {
    // e.g. Natural picked for a CLI brain — the backend refuses, the
    // conversation keeps its mode.
    vi.mocked(invoke).mockRejectedValueOnce("refused");
    await expect(applyModeSwitch(7, "natural")).resolves.toBe(false);
  });
});
