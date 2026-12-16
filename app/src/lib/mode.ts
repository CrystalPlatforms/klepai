// The shared conversation-mode switch (issues #64/#65; four-way since
// v0.1.3, issue #72): the composer's cycle and the Details dropdown both
// persist through this module, so there is exactly one path to
// `set_conversation_mode` and both surfaces stay in sync through the same
// state refresh.

import { invoke } from "@tauri-apps/api/core";

import { unrestrictedWarningDismissed } from "./settings";

export type ConversationMode =
  | "natural"
  | "agent"
  | "unrestricted"
  | "brainstorm";

/** Every mode value the backend accepts — the guard in front of the
 * invoke, mirroring the store's own validation. */
export function isConversationMode(value: string): value is ConversationMode {
  return (
    value === "natural" ||
    value === "agent" ||
    value === "unrestricted" ||
    value === "brainstorm"
  );
}

/** The Brainstorm pipeline's phases (v0.1.3, issue #72), in run order —
 * the mirror of the store's `BRAINSTORM_PHASES`. Stored on the
 * conversation; null means the pipeline has not started (or has finished
 * after Ship). */
export type BrainstormPhase =
  | "ask"
  | "blueprint"
  | "carve"
  | "dispatch"
  | "tdd"
  | "ship";

const BRAINSTORM_PHASES: readonly BrainstormPhase[] = [
  "ask",
  "blueprint",
  "carve",
  "dispatch",
  "tdd",
  "ship",
];

/** The valid-phase guard, mirroring the store's `set_brainstorm_phase`
 * validation: an unknown or stale value reads as no phase at all. */
export function isBrainstormPhase(
  value: string | null | undefined,
): value is BrainstormPhase {
  return (BRAINSTORM_PHASES as readonly string[]).includes(value ?? "");
}

/** Display names for the phase suffix — `tdd` reads all-caps, the rest
 * simply capitalize. */
const BRAINSTORM_PHASE_LABELS: Record<BrainstormPhase, string> = {
  ask: "Ask",
  blueprint: "Blueprint",
  carve: "Carve",
  dispatch: "Dispatch",
  tdd: "TDD",
  ship: "Ship",
};

const MODE_LABELS: Record<ConversationMode, string> = {
  natural: "Natural",
  agent: "Agent",
  unrestricted: "Unrestricted",
  brainstorm: "Brainstorm",
};

/** The label both mode surfaces render (v0.1.3, issue #72): the mode's
 * own name, with the pipeline phase appended while a Brainstorm
 * conversation is mid-pipeline — `Brainstorm: Carve`. A null or unknown
 * phase (not started, finished, stale) reads plain `Brainstorm`;
 * non-Brainstorm modes ignore the phase entirely. */
export function brainstormLabel(
  mode: string,
  phase: string | null | undefined,
): string {
  const base = MODE_LABELS[mode as ConversationMode] ?? mode;
  if (mode !== "brainstorm" || !isBrainstormPhase(phase)) return base;
  return `Brainstorm: ${BRAINSTORM_PHASE_LABELS[phase]}`;
}

/** The composer cycle (issue #64; four-way since v0.1.3, issue #72):
 * Natural → Agent → Unrestricted → Brainstorm → Natural. CLI brains (no
 * Natural, issue #42) cycle Agent → Unrestricted → Brainstorm → Agent.
 * Anything unknown cycles to Agent, exactly like the old two-way toggle
 * treated every non-agent value. */
export function nextMode(
  mode: string,
  naturalAvailable = true,
): ConversationMode {
  if (mode === "agent") return "unrestricted";
  if (mode === "unrestricted") return "brainstorm";
  if (mode === "brainstorm") return naturalAvailable ? "natural" : "agent";
  return "agent";
}

/** Persists the switch and reports whether it landed — callers refresh the
 * conversation list only on success. A failed switch (unknown value,
 * backend refusal) is logged, not thrown: the conversation simply keeps
 * its current mode. */
export async function applyModeSwitch(
  id: number,
  mode: string,
): Promise<boolean> {
  if (!isConversationMode(mode)) {
    console.error("Unknown conversation mode:", mode);
    return false;
  }
  try {
    await invoke("set_conversation_mode", { id, mode });
    return true;
  } catch (err) {
    console.error("Failed to switch mode:", err);
    return false;
  }
}

/** What a requested switch should do (issue #66): `"confirm"` — the entry
 * stops at the Unrestricted warning dialog and the caller opens it
 * (Confirm finishes the switch with `applyModeSwitch`); `"apply"` — the
 * switch goes through at once. Every transition INTO Unrestricted gates
 * until "don't show again" is set; switching AWAY from it never asks. */
export function planModeSwitch(mode: string): "apply" | "confirm" {
  if (mode === "unrestricted" && !unrestrictedWarningDismissed()) {
    return "confirm";
  }
  return "apply";
}
