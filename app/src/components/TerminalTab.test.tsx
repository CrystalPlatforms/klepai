//! TerminalTab (issue #84).
//!
//! Assumptions these tests encode:
//! - On mount the xterm surface opens into the pane and one session spawns
//!   at the FITTED geometry (FitAddon's proposal, not hardcoded numbers).
//! - Backend output events land in the terminal as decoded bytes; user
//!   keystrokes travel from xterm's onData to the session's write.
//! - A shell exit surfaces the "Shell exited" overlay with a Restart
//!   button; restarting kills the old session and spawns a fresh one —
//!   the xterm surface itself is NOT recreated (scrollback survives).
//! - Unmount kills the session and disposes the terminal — switching tabs
//!   never leaks a shell.
//! - NOT tested here: real PTY rendering (HITL), pixel-true refit on
//!   window resize (jsdom has no layout — the resize listener is wired but
//!   its geometry math needs a real surface).

import { beforeEach, describe, expect, it, vi } from "vitest";
import { cleanup, fireEvent, render, screen, waitFor } from "@testing-library/react";
import "@testing-library/jest-dom/vitest";

import type { TerminalApi, TerminalEventPayload } from "@/lib/terminal";
import { TerminalTab } from "./TerminalTab";

// --- xterm.js fakes (third-party canvas boundary — mock, don't simulate) ----

const { FakeTerminal, FakeFitAddon, FakeWebLinksAddon } = vi.hoisted(() => {
  class FakeTerminal {
    static instances: FakeTerminal[] = [];
    written: Array<string | Uint8Array> = [];
    dataHandler: ((data: string) => void) | null = null;
    disposed = false;
    constructor() {
      FakeTerminal.instances.push(this);
    }
    open() {}
    loadAddon() {}
    write(data: string | Uint8Array) {
      this.written.push(data);
    }
    onData(handler: (data: string) => void) {
      this.dataHandler = handler;
      return { dispose: () => void (this.dataHandler = null) };
    }
    focus() {}
    dispose() {
      this.disposed = true;
    }
  }
  class FakeFitAddon {
    static instances: FakeFitAddon[] = [];
    fitCalls = 0;
    constructor() {
      FakeFitAddon.instances.push(this);
    }
    fit() {
      this.fitCalls += 1;
    }
    proposeDimensions() {
      return { cols: 92, rows: 28 };
    }
  }
  class FakeWebLinksAddon {
    static instances: FakeWebLinksAddon[] = [];
    handler: (event: unknown, uri: string) => void;
    constructor(handler: (event: unknown, uri: string) => void) {
      this.handler = handler;
      FakeWebLinksAddon.instances.push(this);
    }
  }
  return { FakeTerminal, FakeFitAddon, FakeWebLinksAddon };
});

vi.mock("@xterm/xterm", () => ({ Terminal: FakeTerminal }));
vi.mock("@xterm/addon-fit", () => ({ FitAddon: FakeFitAddon }));
vi.mock("@xterm/addon-web-links", () => ({ WebLinksAddon: FakeWebLinksAddon }));

// --- The api fake -------------------------------------------------------------

function fakeApi(): TerminalApi & {
  dispatch: (event: TerminalEventPayload) => void;
  spawnCalls: Array<{ cols: number; rows: number }>;
  kills: number[];
} {
  let handler: ((event: TerminalEventPayload) => void) | null = null;
  let nextId = 0;
  const spawnCalls: Array<{ cols: number; rows: number }> = [];
  const kills: number[] = [];
  return {
    spawnCalls,
    kills,
    spawn: vi.fn(async (cols: number, rows: number) => {
      spawnCalls.push({ cols, rows });
      nextId += 1;
      return nextId;
    }),
    write: vi.fn(async () => {}),
    resize: vi.fn(async () => {}),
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
  } as TerminalApi & {
    dispatch: (event: TerminalEventPayload) => void;
    spawnCalls: Array<{ cols: number; rows: number }>;
    kills: number[];
  };
}

beforeEach(() => {
  cleanup();
  FakeTerminal.instances = [];
  FakeFitAddon.instances = [];
  FakeWebLinksAddon.instances = [];
});

describe("TerminalTab", () => {
  it("opens a terminal surface and spawns one session at the fitted geometry", async () => {
    const api = fakeApi();
    render(<TerminalTab api={api} />);

    await waitFor(() => expect(api.spawnCalls).toEqual([{ cols: 92, rows: 28 }]));
    expect(FakeTerminal.instances).toHaveLength(1);
    expect(FakeFitAddon.instances).toHaveLength(1);
  });

  it("renders backend output as decoded bytes and forwards keystrokes", async () => {
    const api = fakeApi();
    render(<TerminalTab api={api} />);
    await waitFor(() => expect(api.spawnCalls).toHaveLength(1));

    const term = FakeTerminal.instances[0];
    const payload = new TextEncoder().encode("$ ready");
    api.dispatch({
      kind: "output",
      id: 1,
      data: btoa(String.fromCharCode(...payload)),
    });
    await waitFor(() => expect(term.written).toHaveLength(1));
    expect(Array.from(term.written[0] as Uint8Array)).toEqual(Array.from(payload));

    // The user types — xterm's onData feeds the session.
    term.dataHandler?.("ls\r");
    await waitFor(() => expect(api.write).toHaveBeenCalledWith(1, "ls\r"));
  });

  it("a shell exit offers Restart; restarting spawns fresh, keeps the surface", async () => {
    const api = fakeApi();
    render(<TerminalTab api={api} />);
    await waitFor(() => expect(api.spawnCalls).toHaveLength(1));

    api.dispatch({ kind: "exit", id: 1 });
    const restart = await screen.findByRole("button", { name: /restart/i });
    expect(screen.getByText(/shell exited/i)).toBeInTheDocument();

    await fireEvent.click(restart);
    await waitFor(() => expect(api.spawnCalls).toHaveLength(2));
    // The shell already announced its own exit — there is nothing left to
    // kill (a restart over a LIVE session killing the old id is pinned in
    // the controller's tests).
    expect(api.kills).toEqual([]);
    // Same surface, no remount — scrollback survives the restart.
    expect(FakeTerminal.instances).toHaveLength(1);
  });

  it("unmount kills the session and disposes the terminal", async () => {
    const api = fakeApi();
    const { unmount } = render(<TerminalTab api={api} />);
    await waitFor(() => expect(api.spawnCalls).toHaveLength(1));

    unmount();
    await waitFor(() => expect(api.kills).toEqual([1]));
    expect(FakeTerminal.instances[0].disposed).toBe(true);
  });
});

// --- Session tabs (HITL follow-up: "opcje Tabs w terminalu") --------------------
//
// Assumptions these tests encode:
// - The pane opens with ONE session tab; a "+" spawns an additional shell
//   and switches to it.
// - Tabs are independent shells: switching never kills anything (inactive
//   surfaces stay mounted and hidden — scrollback survives), and typing
//   lands in the ACTIVE tab's session only.
// - A tab's × kills THAT tab's session and activates a neighbour; closing
//   the last tab closes the whole terminal (the pane shows the empty state).

describe("TerminalTab session tabs", () => {
  it("opens one session tab by default", async () => {
    const api = fakeApi();
    render(<TerminalTab api={api} />);
    await waitFor(() => expect(api.spawnCalls).toHaveLength(1));

    expect(screen.getByRole("tab", { name: "Tab 1" })).toHaveAttribute(
      "aria-selected",
      "true",
    );
    expect(screen.getByRole("button", { name: /new terminal session/i })).toBeInTheDocument();
  });

  it("'+' spawns an additional shell and switches to it", async () => {
    const api = fakeApi();
    render(<TerminalTab api={api} />);
    await waitFor(() => expect(api.spawnCalls).toHaveLength(1));

    await fireEvent.click(screen.getByRole("button", { name: /new terminal session/i }));
    await waitFor(() => expect(api.spawnCalls).toHaveLength(2));

    expect(screen.getByRole("tab", { name: "Tab 2" })).toHaveAttribute(
      "aria-selected",
      "true",
    );
    // The active tab is the new one: typing targets session 2.
    const activeTerm = FakeTerminal.instances[1];
    activeTerm.dataHandler?.("whoami\r");
    await waitFor(() => expect(api.write).toHaveBeenCalledWith(2, "whoami\r"));
  });

  it("switching tabs never kills a session and routes typing to the active one", async () => {
    const api = fakeApi();
    render(<TerminalTab api={api} />);
    await waitFor(() => expect(api.spawnCalls).toHaveLength(1));
    await fireEvent.click(screen.getByRole("button", { name: /new terminal session/i }));
    await waitFor(() => expect(api.spawnCalls).toHaveLength(2));

    await fireEvent.click(screen.getByRole("tab", { name: "Tab 1" }));
    // Nothing died during the switch…
    expect(api.kills).toEqual([]);
    // …and typing lands in session 1's surface.
    FakeTerminal.instances[0].dataHandler?.("pwd\r");
    await waitFor(() => expect(api.write).toHaveBeenCalledWith(1, "pwd\r"));
  });

  it("a tab's × kills that session and activates a neighbour", async () => {
    const api = fakeApi();
    render(<TerminalTab api={api} />);
    await waitFor(() => expect(api.spawnCalls).toHaveLength(1));
    await fireEvent.click(screen.getByRole("button", { name: /new terminal session/i }));
    await waitFor(() => expect(api.spawnCalls).toHaveLength(2));

    await fireEvent.click(screen.getByRole("button", { name: "Close session Tab 2" }));
    await waitFor(() => expect(api.kills).toEqual([2]));
    expect(screen.getByRole("tab", { name: "Tab 1" })).toHaveAttribute(
      "aria-selected",
      "true",
    );
    // The killed surface is gone; its terminal was disposed.
    expect(FakeTerminal.instances[1].disposed).toBe(true);
  });
});

// --- Renaming (HITL #3: right-click rename, "Tab 1 / Tab 2" naming) -------------
//
// Assumptions these tests encode:
// - Right-clicking a tab opens a context menu with Rename (the repo's
//   Radix context-menu idiom, same as the Sidebar conversations).
// - Rename swaps the tab label for an inline input; Enter (or blur) commits
//   the trimmed name, Escape cancels, an EMPTY name keeps the old one.
// - The close button's accessible label follows the tab's current name.

describe("TerminalTab renaming", () => {
  it("right-click offers Rename and the new name sticks", async () => {
    const api = fakeApi();
    render(<TerminalTab api={api} />);
    await waitFor(() => expect(api.spawnCalls).toHaveLength(1));

    await fireEvent.contextMenu(screen.getByRole("tab", { name: "Tab 1" }));
    const renameItem = await screen.findByRole("menuitem", { name: "Rename" });
    await fireEvent.click(renameItem);

    const input = await screen.findByRole("textbox", { name: "Rename tab" });
    await fireEvent.change(input, { target: { value: "build" } });
    await fireEvent.keyDown(input, { key: "Enter" });

    // The committed name is exactly what was typed — no "Tab" prefix forced back on.
    const renamed = screen.getByRole("tab", { name: "build" });
    expect(renamed).toHaveTextContent("build");
    // The close button's label follows the new name.
    expect(screen.getByRole("button", { name: "Close session build" })).toBeInTheDocument();
  });

  it("an empty rename keeps the old name", async () => {
    const api = fakeApi();
    render(<TerminalTab api={api} />);
    await waitFor(() => expect(api.spawnCalls).toHaveLength(1));

    await fireEvent.contextMenu(screen.getByRole("tab", { name: "Tab 1" }));
    await fireEvent.click(await screen.findByRole("menuitem", { name: "Rename" }));
    const input = await screen.findByRole("textbox", { name: "Rename tab" });
    await fireEvent.change(input, { target: { value: "   " } });
    await fireEvent.keyDown(input, { key: "Enter" });

    expect(screen.getByRole("tab", { name: "Tab 1" })).toBeInTheDocument();
    expect(screen.queryByRole("textbox", { name: "Rename tab" })).toBeNull();
  });

  it("Escape cancels the rename", async () => {
    const api = fakeApi();
    render(<TerminalTab api={api} />);
    await waitFor(() => expect(api.spawnCalls).toHaveLength(1));

    await fireEvent.contextMenu(screen.getByRole("tab", { name: "Tab 1" }));
    await fireEvent.click(await screen.findByRole("menuitem", { name: "Rename" }));
    const input = await screen.findByRole("textbox", { name: "Rename tab" });
    await fireEvent.change(input, { target: { value: "draft" } });
    await fireEvent.keyDown(input, { key: "Escape" });

    expect(screen.getByRole("tab", { name: "Tab 1" })).toBeInTheDocument();
    expect(screen.queryByRole("textbox", { name: "Rename tab" })).toBeNull();
  });
});

// --- HITL #4 polish round -------------------------------------------------------
//
// Assumptions these tests encode:
// - http(s) links printed by the shell are clickable: the web-links addon
//   is registered and routes every click through the injected opener seam
//   (never window.open — Tauri opens external URLs through the plugin).
// - The close button has a visible hover affordance; "+" is rendered big
//   enough to be an obvious spawn button.
// - An active rename marks the tab: green border, edit cursor, and the
//   whole title pre-selected so typing replaces it in one go.

describe("TerminalTab polish (HITL #4)", () => {
  it("terminal links open through the injected opener seam", async () => {
    const api = fakeApi();
    const openExternal = vi.fn();
    render(<TerminalTab api={api} openExternal={openExternal} />);
    await waitFor(() => expect(api.spawnCalls).toHaveLength(1));

    expect(FakeWebLinksAddon.instances).toHaveLength(1);
    const event = { preventDefault: vi.fn() };
    FakeWebLinksAddon.instances[0].handler(event, "https://example.com/docs");
    expect(openExternal).toHaveBeenCalledWith("https://example.com/docs");
    expect(event.preventDefault).toHaveBeenCalled();
  });

  it("the close button hovers and '+' is prominent", async () => {
    const api = fakeApi();
    render(<TerminalTab api={api} />);
    await waitFor(() => expect(api.spawnCalls).toHaveLength(1));

    expect(screen.getByRole("button", { name: "Close session Tab 1" })).toHaveClass(
      "hover:text-foreground",
    );
    expect(screen.getByRole("button", { name: /new terminal session/i })).toHaveClass(
      "text-base",
    );
  });

  it("an active rename shows the accent border, edit cursor and selects the whole title", async () => {
    const api = fakeApi();
    render(<TerminalTab api={api} />);
    await waitFor(() => expect(api.spawnCalls).toHaveLength(1));

    await fireEvent.contextMenu(screen.getByRole("tab", { name: "Tab 1" }));
    await fireEvent.click(await screen.findByRole("menuitem", { name: "Rename" }));
    const input = (await screen.findByRole("textbox", {
      name: "Rename tab",
    })) as HTMLInputElement;

    // umux parity: accent border + soft glow, edit cursor.
    expect(input).toHaveClass("border-blue-500/60");
    expect(input).toHaveClass("ring-2");
    expect(input).toHaveClass("cursor-text");
    // The whole title starts selected — typing replaces it in one go.
    expect(input.selectionStart).toBe(0);
    expect(input.selectionEnd).toBe(input.value?.length);
  });
});

// --- umux parity for the rename flow (HITL #5: "zrób jak w umux") ----------------
//
// Assumptions these tests encode:
// - DOUBLE-CLICK on a tab starts the rename, same as the context menu item.
// - The input opens holding the CURRENT name, fully selected on focus.
// - BLUR commits (like umux), Escape cancels, an empty commit is a cancel.

describe("TerminalTab rename umux parity", () => {
  it("double-click starts the rename with the current name selected", async () => {
    const api = fakeApi();
    render(<TerminalTab api={api} />);
    await waitFor(() => expect(api.spawnCalls).toHaveLength(1));

    await fireEvent.doubleClick(screen.getByRole("tab", { name: "Tab 1" }));
    const input = (await screen.findByRole("textbox", {
      name: "Rename tab",
    })) as HTMLInputElement;
    expect(input.value).toBe("Tab 1");
    expect(input.selectionStart).toBe(0);
    expect(input.selectionEnd).toBe("Tab 1".length);
  });

  it("blur commits the rename", async () => {
    const api = fakeApi();
    render(<TerminalTab api={api} />);
    await waitFor(() => expect(api.spawnCalls).toHaveLength(1));

    await fireEvent.contextMenu(screen.getByRole("tab", { name: "Tab 1" }));
    await fireEvent.click(await screen.findByRole("menuitem", { name: "Rename" }));
    const input = (await screen.findByRole("textbox", {
      name: "Rename tab",
    })) as HTMLInputElement;
    await fireEvent.change(input, { target: { value: "server" } });
    await fireEvent.blur(input);

    expect(screen.getByRole("tab", { name: "server" })).toBeInTheDocument();
    expect(screen.queryByRole("textbox", { name: "Rename tab" })).toBeNull();
  });
});

// --- Rename typing mechanics (HITL #6: "jak pisze to nic sie nie zaznacza") -----
//
// Assumptions these tests encode:
// - Opening the rename selects the WHOLE title once (caret inside, ready to
//   type over it) — and that selection happens exactly ONCE: typing must
//   leave the caret alone, no per-keystroke re-selection.

describe("TerminalTab rename typing mechanics", () => {
  it("typing keeps the caret alone — the whole-title selection does not repeat", async () => {
    const api = fakeApi();
    render(<TerminalTab api={api} />);
    await waitFor(() => expect(api.spawnCalls).toHaveLength(1));

    await fireEvent.doubleClick(screen.getByRole("tab", { name: "Tab 1" }));
    const input = (await screen.findByRole("textbox", {
      name: "Rename tab",
    })) as HTMLInputElement;
    // On open: everything selected.
    expect(input.selectionStart).toBe(0);
    expect(input.selectionEnd).toBe(input.value.length);

    // One keystroke in: the selection collapsed to a plain caret — the
    // mount-time select() must NOT re-run on every render.
    await fireEvent.change(input, { target: { value: "Tab 1x" } });
    expect(input.selectionStart).toBe(input.selectionEnd);
  });
});

// --- Rename focus (HITL #7: "kursor ma tam już być — jak piszę, to tam pisze") ---
//
// Assumptions these tests encode:
// - Opening the rename (menu path AND double-click) puts the CARET in the
//   input: the input is the document's active element, so the first keystroke
//   lands there with no extra click. Radix returns focus to the trigger when
//   the menu closes — the mount effect must win that race.

describe("TerminalTab rename focus", () => {
  it("the rename input owns the caret immediately (menu path)", async () => {
    const api = fakeApi();
    render(<TerminalTab api={api} />);
    await waitFor(() => expect(api.spawnCalls).toHaveLength(1));

    await fireEvent.contextMenu(screen.getByRole("tab", { name: "Tab 1" }));
    await fireEvent.click(await screen.findByRole("menuitem", { name: "Rename" }));
    const input = (await screen.findByRole("textbox", {
      name: "Rename tab",
    })) as HTMLInputElement;
    expect(document.activeElement).toBe(input);
    // And the whole title is selected for typing over.
    expect(input.selectionStart).toBe(0);
    expect(input.selectionEnd).toBe(input.value.length);
  });
});
