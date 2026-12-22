// lib/terminal — the Terminal tab's session controller (issue #84).
//
// Deep module like lib/updater.ts: TerminalSession owns the whole session
// state machine over an injected TerminalApi (the Tauri command/event
// boundary) and an injected TerminalRenderer (the xterm.js boundary), so
// every behaviorally interesting part runs under jsdom with fakes.
//
// Assumptions these tests encode:
// - Output events carry base64 PTY bytes; decodeOutput turns them back into
//   raw bytes for the renderer (UTF-8 sequences split across chunks survive).
// - start() subscribes to the event stream BEFORE spawning, so no early
//   output is missed, and flips the status to "live" once the backend
//   returns the session id.
// - Keystrokes and resizes only travel while a session is live; a failed
//   keystroke (the shell died underneath us) flips the status to "exited"
//   so the UI offers a restart instead of a dead prompt.
// - An exit event for the CURRENT session marks it exited; events for a
//   replaced session are ignored (restarts never resurrect old news).
// - restart() kills the old session and spawns a fresh one; subsequent
//   keystrokes travel to the NEW id.
// - stop() kills the live session and detaches the event listener — the
//   tab unmount must not leak a shell or a subscription.
// - NOT tested here: the real Tauri round-trip (defaultTerminalApi —
//   compile-checked, HITL-verified), xterm.js rendering (component-level
//   seam, HITL-verified).

import { describe, expect, it, vi } from "vitest";

import {
  TerminalSession,
  decodeOutput,
  type TerminalApi,
  type TerminalEventPayload,
  type TerminalRenderer,
  type TerminalStatus,
} from "./terminal";

function b64(text: string): string {
  return btoa(text);
}

const utf8 = (text: string): Uint8Array => new TextEncoder().encode(text);

/** A fake api whose spawn hands out increasing ids and whose event
 * subscription records the handler for manual dispatch in tests. */
function fakeApi(): TerminalApi & {
  dispatch: (event: TerminalEventPayload) => void;
  spawnCalls: Array<{ cols: number; rows: number }>;
  writes: Array<{ id: number; data: string }>;
  resizes: Array<{ id: number; cols: number; rows: number }>;
  kills: number[];
} {
  let handler: ((event: TerminalEventPayload) => void) | null = null;
  let nextId = 0;
  const spawnCalls: Array<{ cols: number; rows: number }> = [];
  const writes: Array<{ id: number; data: string }> = [];
  const resizes: Array<{ id: number; cols: number; rows: number }> = [];
  const kills: number[] = [];
  return {
    spawnCalls,
    writes,
    resizes,
    kills,
    spawn: vi.fn(async (cols: number, rows: number) => {
      spawnCalls.push({ cols, rows });
      nextId += 1;
      return nextId;
    }),
    write: vi.fn(async (id: number, data: string) => {
      writes.push({ id, data });
    }),
    resize: vi.fn(async (id: number, cols: number, rows: number) => {
      resizes.push({ id, cols, rows });
    }),
    kill: vi.fn(async (id: number) => {
      kills.push(id);
    }),
    onEvent: vi.fn(async (h: (event: TerminalEventPayload) => void) => {
      handler = h;
      return () => {
        handler = null;
      };
    }),
    dispatch: (event) => handler?.(event),
  };
}

function fakeRenderer(): TerminalRenderer & { chunks: Uint8Array[] } {
  const chunks: Uint8Array[] = [];
  return { chunks, writeBytes: (bytes) => chunks.push(bytes) };
}

/** A started session over the fake api — the common RED→GREEN fixture. */
async function startedSession() {
  const api = fakeApi();
  const renderer = fakeRenderer();
  const session = new TerminalSession(api, renderer);
  await session.start(80, 24);
  return { api, renderer, session };
}

describe("decodeOutput", () => {
  it("turns base64 PTY bytes back into raw bytes", () => {
    expect(Array.from(decodeOutput(b64("ok")))).toEqual(Array.from(utf8("ok")));
  });
});

describe("TerminalSession", () => {
  it("start subscribes before spawning and goes live with the returned id", async () => {
    const api = fakeApi();
    const session = new TerminalSession(api, fakeRenderer());

    const pending = session.start(100, 30);
    // The subscription is in place while the spawn promise is in flight —
    // output that races the spawn still lands.
    expect(api.onEvent).toHaveBeenCalled();
    await pending;

    expect(session.status).toBe("live");
    expect(api.spawnCalls).toEqual([{ cols: 100, rows: 30 }]);
  });

  it("forwards decoded output events to the renderer", async () => {
    const { api, renderer, session } = await startedSession();
    api.dispatch({ kind: "output", id: 1, data: b64("$ ") });

    expect(renderer.chunks).toHaveLength(1);
    expect(Array.from(renderer.chunks[0])).toEqual(Array.from(utf8("$ ",)));
    expect(session.status).toBe("live");
  });

  it("keystrokes travel to the live session id", async () => {
    const { api, session } = await startedSession();
    await session.keystroke("ls\r");
    expect(api.writes).toEqual([{ id: 1, data: "ls\r" }]);
    expect(session.status).toBe("live");
  });

  it("resizes travel to the live session id", async () => {
    const { api, session } = await startedSession();
    await session.resized(120, 40);
    expect(api.resizes).toEqual([{ id: 1, cols: 120, rows: 40 }]);
  });

  it("an exit event marks the session exited and silences keystrokes", async () => {
    const { api, session } = await startedSession();
    api.dispatch({ kind: "exit", id: 1 });

    expect(session.status).toBe("exited");
    await session.keystroke("echo hi\r");
    expect(api.writes).toHaveLength(0);
  });

  it("a failed keystroke on a dead shell marks the session exited", async () => {
    const { api, session } = await startedSession();
    // The shell dies without an exit event reaching us first (race) — the
    // backend's write errors out ("no terminal session").
    vi.mocked(api.write).mockRejectedValueOnce(new Error("no terminal session 1"));

    await session.keystroke("echo hi\r");
    expect(session.status).toBe("exited");
  });

  it("events for a replaced session are ignored", async () => {
    const { api, session } = await startedSession();
    await session.restart(80, 24);
    expect(session.id).toBe(2);

    api.dispatch({ kind: "exit", id: 1 });
    expect(session.status).toBe("live");
  });

  it("restart kills the old session and keystrokes reach the new one", async () => {
    const { api, session } = await startedSession();
    await session.restart(100, 30);

    expect(api.kills).toEqual([1]);
    expect(api.spawnCalls).toEqual([
      { cols: 80, rows: 24 },
      { cols: 100, rows: 30 },
    ]);
    await session.keystroke("echo hi\r");
    expect(api.writes).toEqual([{ id: 2, data: "echo hi\r" }]);
  });

  it("stop kills the live session and detaches the listener", async () => {
    const { api, session } = await startedSession();
    await session.stop();

    expect(api.kills).toEqual([1]);
    expect(session.status).toBe("idle");
    // Detached: dispatching after stop must not resurrect anything.
    api.dispatch({ kind: "output", id: 1, data: b64("late") });
    expect(session.status).toBe("idle");
  });

  it("stop on a never-started session only detaches", async () => {
    const api = fakeApi();
    const session = new TerminalSession(api, fakeRenderer());
    await session.stop();
    expect(api.kills).toHaveLength(0);
  });

  it("notifies the status listener on every transition", async () => {
    const api = fakeApi();
    const statuses: TerminalStatus[] = [];
    const session = new TerminalSession(api, fakeRenderer(), (s) => statuses.push(s));

    await session.start(80, 24);
    api.dispatch({ kind: "exit", id: 1 });
    await session.restart(80, 24);
    await session.stop();

    expect(statuses).toEqual([
      "starting",
      "live",
      "exited",
      "idle", // restart's stop
      "starting", // restart's start
      "live",
      "idle", // final stop
    ]);
  });
});
