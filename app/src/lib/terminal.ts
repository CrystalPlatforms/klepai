// lib/terminal — the Terminal tab's session controller (issue #84).
//
// Deep module like lib/updater.ts: TerminalSession owns the whole session
// state machine; the boundaries sit behind seams so tests swap them for
// fakes — TerminalApi (the Tauri commands + terminal-output/terminal-exit
// events) and TerminalRenderer (xterm.js in the component). The Rust side
// is the terminal.rs hub; the event payload shapes mirror its
// TerminalEvent serialization exactly ({ kind, id, data? }, data base64).

import { invoke } from "@tauri-apps/api/core";
import { listen } from "@tauri-apps/api/event";

// --- The seams ------------------------------------------------------------------

/** The event the Rust hub emits — mirrors terminal.rs TerminalEvent. */
export interface TerminalEventPayload {
  kind: "output" | "exit";
  id: number;
  /** base64 of the raw PTY bytes; present on kind "output" only. */
  data?: string;
}

export interface TerminalApi {
  /** Spawns the user's login shell at the given geometry; resolves the id
   * every other call takes. */
  spawn(cols: number, rows: number): Promise<number>;
  write(id: number, data: string): Promise<void>;
  resize(id: number, cols: number, rows: number): Promise<void>;
  kill(id: number): Promise<void>;
  /** Subscribes to both terminal events (output + exit); resolves the
   * detach function. Must be called before spawn so no early output is
   * missed. */
  onEvent(handler: (event: TerminalEventPayload) => void): Promise<() => void>;
}

// The real adapter. The two Rust event names merge into one stream here —
// the controller only cares about the payload's kind tag.
export const defaultTerminalApi: TerminalApi = {
  spawn: (cols, rows) => invoke<number>("terminal_spawn", { cols, rows }),
  write: (id, data) => invoke("terminal_write", { id, data }),
  resize: (id, cols, rows) => invoke("terminal_resize", { id, cols, rows }),
  kill: (id) => invoke("terminal_kill", { id }),
  onEvent: async (handler) => {
    const unlistenOutput = await listen<TerminalEventPayload>(
      "terminal-output",
      (event) => handler(event.payload),
    );
    const unlistenExit = await listen<TerminalEventPayload>(
      "terminal-exit",
      (event) => handler(event.payload),
    );
    return () => {
      unlistenOutput();
      unlistenExit();
    };
  },
};

/** The renderer boundary — the component adapts xterm.js to this. */
export interface TerminalRenderer {
  writeBytes(bytes: Uint8Array): void;
}

// --- Pure helpers ----------------------------------------------------------------

/** Decodes the hub's base64 transport back into PTY bytes. `atob` exists in
 * the webview and in jsdom; a malformed payload degrades to empty bytes
 * rather than crashing the event handler. */
export function decodeOutput(data: string): Uint8Array {
  try {
    const binary = atob(data);
    const bytes = new Uint8Array(binary.length);
    for (let i = 0; i < binary.length; i += 1) {
      bytes[i] = binary.charCodeAt(i);
    }
    return bytes;
  } catch {
    return new Uint8Array(0);
  }
}

// --- The session -------------------------------------------------------------------

export type TerminalStatus = "idle" | "starting" | "live" | "exited";

/**
 * One terminal session's whole life: subscribe → spawn → stream → exit,
 * plus restart and stop. The component holds one instance for the pane's
 * lifetime; the xterm surface survives sessions (scrollback stays across
 * restarts — like closing a shell tab and opening a new one).
 */
export class TerminalSession {
  /** The live session id — null while starting or once exited/stopped. */
  id: number | null = null;
  status: TerminalStatus = "idle";

  constructor(
    private readonly api: TerminalApi,
    private readonly renderer: TerminalRenderer,
    /** Change notifications for reactive UIs — fires on every transition,
     * after the field is updated. */
    private readonly onStatusChange?: (status: TerminalStatus) => void,
  ) {}

  private setStatus(status: TerminalStatus): void {
    this.status = status;
    this.onStatusChange?.(status);
  }

  /** Subscribes to the event stream first (never miss early output), then
   * spawns the shell. Resolves when the session is live. */
  async start(cols: number, rows: number): Promise<void> {
    this.setStatus("starting");
    this.unlisten = await this.api.onEvent((event) => this.handleEvent(event));
    this.id = await this.api.spawn(cols, rows);
    this.setStatus("live");
  }

  /** Feeds user keystrokes through to the shell. A failed write means the
   * shell died underneath us — flip to exited so the UI offers a restart
   * instead of leaving a dead prompt. */
  async keystroke(data: string): Promise<void> {
    if (this.status !== "live" || this.id === null) return;
    try {
      await this.api.write(this.id, data);
    } catch (error) {
      console.error("[terminal] write failed:", error);
      this.id = null;
      this.setStatus("exited");
    }
  }

  /** PTY resize from the fitted surface; a dead session just ignores it. */
  async resized(cols: number, rows: number): Promise<void> {
    if (this.status !== "live" || this.id === null) return;
    try {
      await this.api.resize(this.id, cols, rows);
    } catch (error) {
      console.error("[terminal] resize failed:", error);
    }
  }

  /** Kills the current session (if any) and spawns a fresh one at the given
   * geometry. The renderer is NOT cleared — scrollback of the old shell
   * stays visible above the new prompt. */
  async restart(cols: number, rows: number): Promise<void> {
    await this.stop();
    await this.start(cols, rows);
  }

  /** Ends the session for good (tab unmount): kill the shell, detach the
   * listener. Safe on a never-started session. */
  async stop(): Promise<void> {
    if (this.id !== null) {
      const id = this.id;
      this.id = null;
      try {
        await this.api.kill(id);
      } catch (error) {
        console.error("[terminal] kill failed:", error);
      }
    }
    this.unlisten?.();
    this.unlisten = null;
    if (this.status !== "starting") this.setStatus("idle");
  }

  private unlisten: (() => void) | null = null;

  /** Routes one backend event. Only the CURRENT session's events matter —
   * a replaced session's stragglers are ignored, never resurrected. */
  private handleEvent(event: TerminalEventPayload): void {
    if (this.id === null || event.id !== this.id) return;
    if (event.kind === "output" && event.data !== undefined) {
      this.renderer.writeBytes(decodeOutput(event.data));
    } else if (event.kind === "exit") {
      this.id = null;
      this.setStatus("exited");
    }
  }
}
