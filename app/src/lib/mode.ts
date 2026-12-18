// The shared conversation-mode switch (issues #64/#65; three-way since the
// v0.1.3 PO fix): the composer's cycle and the Details dropdown both
// persist through this module, so there is exactly one path to
// `set_conversation_mode` and both surfaces stay in sync through the same
// state refresh. The gate-less behavior is no longer a mode — it lives on
// the per-conversation Unrestricted switch this module also persists.

import { invoke } from "@tauri-apps/api/core";

export type ConversationMode = "natural" | "agent" | "brainstorm";

/** Every mode value the backend accepts — the guard in front of the
 * invoke, mirroring the store's own validation. `unrestricted` stopped
 * being a mode (v0.1.3 PO fix); it is a per-conversation switch now. */
export function isConversationMode(value: string): value is ConversationMode {
  return (
    value === "natural" || value === "agent" || value === "brainstorm"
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

/** The composer cycle (issue #64; three-way since the v0.1.3 PO fix):
 * Natural → Agent → Brainstorm → Natural. CLI brains (no Natural, issue
 * #42) cycle Agent → Brainstorm → Agent. Anything unknown cycles to
 * Agent, exactly like the old toggle treated every non-agent value. */
export function nextMode(
  mode: string,
  naturalAvailable = true,
): ConversationMode {
  if (mode === "agent") return "brainstorm";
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

/** Persists the per-conversation Unrestricted switch (v0.1.3 PO fix) and
 * reports whether it landed — the same contract as `applyModeSwitch`. On,
 * every send runs with the gates off, whatever the mode; off, the mode's
 * own gates stand. The warning dialog (issue #66) gates the flip to ON —
 * the caller decides, this only writes. */
export async function applyUnrestrictedSwitch(
  id: number,
  unrestricted: boolean,
): Promise<boolean> {
  try {
    await invoke("set_conversation_unrestricted", { id, unrestricted });
    return true;
  } catch (err) {
    console.error("Failed to switch Unrestricted:", err);
    return false;
  }
}
