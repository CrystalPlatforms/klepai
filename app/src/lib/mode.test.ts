//! The shared conversation-mode switch (issues #64/#65/#66).
//!
//! Assumptions these tests encode:
//! - The composer cycle walks Natural → Agent → Unrestricted → Natural; any
//!   unknown value cycles to Agent, exactly like the old two-way toggle
//!   treated every non-agent value.
//! - Every entry INTO Unrestricted stops at the warning gate until "don't
//!   show again" is set; Natural and Agent — and so every switch AWAY from
//!   Unrestricted — go through at once, never asking.
//! - `applyModeSwitch` persists through the `set_conversation_mode` invoke
//!   and reports whether it landed. An unknown mode never reaches invoke;
//!   a refused invoke is reported as a failed switch (false), not thrown —
//!   the conversation simply keeps its current mode.

import { beforeEach, describe, expect, it, vi } from "vitest";

import { invoke } from "@tauri-apps/api/core";

import { applyModeSwitch, nextMode, planModeSwitch } from "./mode";
import { setUnrestrictedWarningDismissed } from "./settings";

vi.mock("@tauri-apps/api/core", () => ({ invoke: vi.fn() }));

describe("nextMode — the composer cycle (issue #64)", () => {
  it("walks Natural → Agent → Unrestricted → Natural", () => {
    expect(nextMode("natural")).toBe("agent");
    expect(nextMode("agent")).toBe("unrestricted");
    expect(nextMode("unrestricted")).toBe("natural");
  });

  it("cycles any unknown value to Agent, like the old toggle", () => {
    expect(nextMode("")).toBe("agent");
    expect(nextMode("whatever")).toBe("agent");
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

  it("never gates Natural or Agent — leaving Unrestricted asks nothing", () => {
    // The dismissal is deliberately unset: only the Unrestricted direction
    // ever stops, from either surface.
    expect(planModeSwitch("natural")).toBe("apply");
    expect(planModeSwitch("agent")).toBe("apply");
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
