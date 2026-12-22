// TerminalTab (issue #84 + HITL follow-ups) — the Details sidebar's
// terminal: multiple session TABS over real PTYs.
//
// Two layers:
// - TerminalTab: the tab strip (one shell per tab, "+" spawns, "×" closes)
//   and which surface is visible. Tabs are numbered "1", "2", ….
// - TerminalSurface: one xterm.js surface + its TerminalSession — the
//   bridging moved here unchanged from the original single-session tab.
//
// Surfaces stay MOUNTED while hidden (inactive tabs keep their scrollback
// and their shell alive — exactly like terminal app tabs); only closing a
// tab (or unmounting the whole pane) kills its shell. The session logic
// itself lives in lib/terminal.ts (fully unit-tested); this file is the
// xterm.js + UI adapter.

import { useEffect, useRef, useState } from "react";
import { Terminal } from "@xterm/xterm";
import { FitAddon } from "@xterm/addon-fit";
import { WebLinksAddon } from "@xterm/addon-web-links";
import "@xterm/xterm/css/xterm.css";

import {
  defaultTerminalApi,
  TerminalSession,
  type TerminalApi,
  type TerminalStatus,
} from "@/lib/terminal";
import { openUrl } from "@tauri-apps/plugin-opener";
import { Button } from "@/components/ui/button";
import { ContextMenu, ContextMenuContent, ContextMenuItem, ContextMenuTrigger } from "@/components/ui/context-menu";
import { cn } from "@/lib/utils";
import { IconPencil, IconX } from "@/components/ui/icons";

const FALLBACK_GEOMETRY = { cols: 80, rows: 24 };

/** One numbered session tab. `key` is the stable React id, `title` the
 * label ("1", "2", …) — never a recycled number within one pane. */
interface SessionTab {
  key: number;
  title: string;
}

// --- One surface ----------------------------------------------------------------

function TerminalSurface({
  api,
  openExternal,
}: {
  api: TerminalApi;
  /** Where clicked http(s) links go — the opener seam (tests inject). */
  openExternal: (url: string) => void;
}) {
  const hostRef = useRef<HTMLDivElement | null>(null);
  const sessionRef = useRef<TerminalSession | null>(null);
  const fitRef = useRef<FitAddon | null>(null);
  const [status, setStatus] = useState<TerminalStatus>("idle");

  useEffect(() => {
    const host = hostRef.current;
    if (!host) return;

    const term = new Terminal({
      fontFamily: "ui-monospace, SFMono-Regular, Menlo, monospace",
      fontSize: 12,
      cursorBlink: true,
      allowProposedApi: true,
    });
    const fit = new FitAddon();
    term.loadAddon(fit);
    term.open(host);
    fit.fit();

    // Links printed by the shell are clickable: the addon detects http(s)
    // and hands the URI here — external opening rides the opener plugin,
    // never window.open (same rule as the update banner's links).
    term.loadAddon(
      new WebLinksAddon((event, uri) => {
        event.preventDefault();
        openExternal(uri);
      }),
    );

    const session = new TerminalSession(
      api,
      { writeBytes: (bytes) => term.write(bytes) },
      setStatus,
    );
    sessionRef.current = session;
    fitRef.current = fit;

    const dims = fit.proposeDimensions() ?? FALLBACK_GEOMETRY;
    void session.start(dims.cols, dims.rows).then(() => term.focus());

    // xterm delivers every keystroke as raw input (\r for Enter included) —
    // exactly what the PTY writer expects.
    term.onData((data) => void session.keystroke(data));

    // The pane's width is fixed; the app window's resize still changes the
    // usable rows — refit and push the geometry into the PTY. jsdom has no
    // layout, so the fit addon drives the size in tests too.
    const refit = () => {
      fit.fit();
      const next = fit.proposeDimensions();
      // A hidden (display:none) surface proposes 0s — pushing that into
      // the PTY would shrink the shell to nothing; keep the last geometry.
      if (next && next.cols > 0 && next.rows > 0) void session.resized(next.cols, next.rows);
    };
    window.addEventListener("resize", refit);

    // The pane is user-resizable (drag handle on its edge) — the host's
    // size change is the geometry change. ResizeObserver is standard in the
    // webviews; the guard keeps jsdom (no observer, no layout) honest.
    let observer: ResizeObserver | null = null;
    if (typeof ResizeObserver !== "undefined") {
      observer = new ResizeObserver(refit);
      observer.observe(host);
    }

    return () => {
      window.removeEventListener("resize", refit);
      observer?.disconnect();
      void session.stop();
      term.dispose();
      sessionRef.current = null;
    };
  }, [api]);

  const restart = () => {
    const session = sessionRef.current;
    const dims = fitRef.current?.proposeDimensions() ?? FALLBACK_GEOMETRY;
    if (session) void session.restart(dims.cols, dims.rows);
  };

  return (
    <div className="relative min-h-0 flex-1">
      <div ref={hostRef} aria-label="Terminal session" className="absolute inset-0 p-2" />
      {status === "exited" && (
        <div className="absolute inset-0 flex flex-col items-center justify-center gap-2 bg-background/80">
          <p className="text-xs text-muted-foreground">Shell exited.</p>
          <Button size="sm" onClick={restart}>
            Restart
          </Button>
        </div>
      )}
    </div>
  );
}

// --- The pane -------------------------------------------------------------------

interface TerminalTabProps {
  /** The backend seam — `defaultTerminalApi` unless a test injects a fake. */
  api?: TerminalApi;
  /** The external-opener seam for terminal links — tests assert through it. */
  openExternal?: (url: string) => void;
}

export function TerminalTab({
  api = defaultTerminalApi,
  openExternal = openUrl,
}: TerminalTabProps) {
  const [tabs, setTabs] = useState<SessionTab[]>([{ key: 1, title: "Tab 1" }]);
  const [activeKey, setActiveKey] = useState(1);
  const nextKey = useRef(2);
  /** The tab being renamed and its draft (right-click or double-click). */
  const [renamingKey, setRenamingKey] = useState<number | null>(null);
  const [renameDraft, setRenameDraft] = useState("");
  /** The rename input — focus + select-all run ONCE per rename (the effect
   * below), never per keystroke: an inline ref callback would re-select on
   * every re-render and grab the whole title after each typed letter. */
  const renameInputRef = useRef<HTMLInputElement | null>(null);

  useEffect(() => {
    if (renamingKey === null) return;
    // The caret MUST already live here (HITL #7: the first keystroke lands
    // in the input with no extra click). One microtask AFTER the menu
    // closes: Radix's FocusScope still traps focus while its content
    // unmounts — a same-flush focus() gets swallowed by the trap.
    queueMicrotask(() => {
      const input = renameInputRef.current;
      if (input === null) return;
      input.focus();
      input.select();
    });
  }, [renamingKey]);

  const openSession = () => {
    const key = nextKey.current;
    nextKey.current += 1;
    setTabs((current) => [...current, { key, title: `Tab ${key}` }]);
    setActiveKey(key);
  };

  const closeSession = (key: number) => {
    const index = tabs.findIndex((tab) => tab.key === key);
    const remaining = tabs.filter((tab) => tab.key !== key);
    setTabs(remaining);
    // Closing the active tab activates a neighbour; closing any other tab
    // keeps the active one untouched. The last tab's close empties the pane.
    if (activeKey === key) {
      const neighbour = remaining[Math.max(0, index - 1)] ?? remaining[0];
      setActiveKey(neighbour ? neighbour.key : 0);
    }
  };

  const startRename = (key: number) => {
    setRenamingKey(key);
    setRenameDraft(tabs.find((tab) => tab.key === key)?.title ?? "");
  };

  /** Commits the trimmed draft; an empty draft keeps the old name. Safe to
   * run twice (Enter commits, the unmount blur re-fires the guard). */
  const commitRename = () => {
    if (renamingKey === null) return;
    const name = renameDraft.trim();
    if (name.length > 0) {
      setTabs((current) =>
        current.map((tab) => (tab.key === renamingKey ? { ...tab, title: name } : tab)),
      );
    }
    setRenamingKey(null);
  };

  return (
    <div className="flex min-h-0 flex-1 flex-col">
      {/* The session strip: one pill per shell — `[Tab 1 [×]]` — the ×
          INSIDE the pill next to the label, right-click renames (the
          Sidebar's context-menu idiom). Inactive surfaces stay mounted
          (hidden below) — switching tabs never kills a shell. */}
      <div
        role="tablist"
        aria-label="Terminal sessions"
        className="flex items-center gap-1 border-b border-sidebar-border px-2 py-1"
      >
        {tabs.map((tab) => (
          <div
            key={tab.key}
            className={cn(
              "flex items-center rounded-md",
              tab.key === activeKey
                ? "bg-accent text-accent-foreground"
                : "hover:bg-accent/50",
            )}
          >
            <ContextMenu>
              <ContextMenuTrigger asChild>
                {renamingKey === tab.key ? (
                  <input
                    aria-label="Rename tab"
                    autoFocus
                    // umux parity: re-clicking the field re-selects all, but
                    // typing never does — the mount select lives in the
                    // renamingKey effect above.
                    onFocus={(event) => event.currentTarget.select()}
                    ref={(node) => {
                      renameInputRef.current = node;
                    }}
                    value={renameDraft}
                    onChange={(event) => setRenameDraft(event.target.value)}
                    onClick={(event) => event.stopPropagation()}
                    onDoubleClick={(event) => event.stopPropagation()}
                    onKeyDown={(event) => {
                      if (event.key === "Enter") commitRename();
                      if (event.key === "Escape") setRenamingKey(null);
                    }}
                    onBlur={commitRename}
                    className="w-[110px] cursor-text rounded-[4px] border border-blue-500/60 bg-input px-[7px] py-0 text-xs outline-none ring-2 ring-blue-500/15"
                  />
                ) : (
                  <button
                    role="tab"
                    aria-selected={tab.key === activeKey}
                    title={`Terminal session ${tab.title}`}
                    onClick={() => setActiveKey(tab.key)}
                    // umux parity: double-click renames, same as the menu item.
                    onDoubleClick={() => startRename(tab.key)}
                    className="px-2 py-0.5 text-xs font-medium"
                  >
                    {tab.title}
                  </button>
                )}
              </ContextMenuTrigger>
              {/* onCloseAutoFocus stays off: Radix would hand focus back to
                  the trigger the moment the menu closes and the input's
                  blur would cancel the rename before it starts (HITL #7) —
                  the renamingKey effect owns the caret instead. */}
              <ContextMenuContent onCloseAutoFocus={(event) => event.preventDefault()}>
                <ContextMenuItem onSelect={() => startRename(tab.key)}>
                  <IconPencil className="mr-2 h-4 w-4" />
                  Rename
                </ContextMenuItem>
              </ContextMenuContent>
            </ContextMenu>
            <button
              aria-label={`Close session ${tab.title}`}
              onClick={() => closeSession(tab.key)}
              className="rounded p-0.5 text-muted-foreground hover:bg-accent/60 hover:text-foreground"
            >
              <IconX className="h-3 w-3" />
            </button>
          </div>
        ))}
        <button
          aria-label="New terminal session"
          onClick={openSession}
          className="rounded px-2 py-0.5 text-base leading-none text-muted-foreground hover:bg-accent/50 hover:text-foreground"
        >
          +
        </button>
      </div>

      {/* Every opened surface stays mounted for the pane's life; `hidden`
          parks the inactive ones without killing their shells. */}
      {tabs.map((tab) => (
        <div
          key={tab.key}
          className={cn("flex min-h-0 flex-1 flex-col", tab.key !== activeKey && "hidden")}
        >
          <TerminalSurface api={api} openExternal={openExternal} />
        </div>
      ))}
    </div>
  );
}
