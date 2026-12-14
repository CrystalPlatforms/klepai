// The shared conversation-mode switch (issues #64/#65): the composer's
// three-way cycle and the Details pills both persist through this module,
// so there is exactly one path to `set_conversation_mode` and both
// surfaces stay in sync through the same state refresh.

import { invoke } from "@tauri-apps/api/core";

export type ConversationMode = "natural" | "agent" | "unrestricted";

/** Every mode value the backend accepts — the guard in front of the
 * invoke, mirroring the store's own validation. */
export function isConversationMode(value: string): value is ConversationMode {
  return value === "natural" || value === "agent" || value === "unrestricted";
}

/** The composer cycle (issue #64): Natural → Agent → Unrestricted →
 * Natural. Anything unknown cycles to Agent, exactly like the old
 * two-way toggle treated every non-agent value. */
export function nextMode(mode: string): ConversationMode {
  if (mode === "agent") return "unrestricted";
  if (mode === "unrestricted") return "natural";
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
