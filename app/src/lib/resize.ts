// lib/resize — draggable pane widths for both sidebars (issue #84 follow-up
// from HITL: resize the Details and Sidebar panes, capped at 60% of the
// window).
//
// One hook serves both panes: the direction names which edge owns the drag
// (a right-docked pane resizes from its LEFT edge, a left-docked one from
// its RIGHT). The width clamps live against window.innerWidth during the
// drag, and an optional storage key persists the final width across
// sessions — presentation-only state in the webview's localStorage, the
// same trade-off as lib/settings.ts. The pointermove/pointerup listeners
// attach to document only while a drag is active, so a pane that is never
// dragged costs nothing.

import { useCallback, useEffect, useRef, useState } from "react";

/** The hard floor — below this neither pane is usable. */
export const MIN_PANE_WIDTH = 200;
/** The hard ceiling — no pane ever takes more than 60% of the window. */
export const MAX_WINDOW_FRACTION = 0.6;

/** The one clamp both panes share: min ≤ width ≤ 60% of the window. On a
 * window so small that 60% dips under the min, the min wins. */
export function clampPaneWidth(width: number, windowWidth: number): number {
  const cap = Math.floor(windowWidth * MAX_WINDOW_FRACTION);
  const max = Math.max(MIN_PANE_WIDTH, cap);
  return Math.min(Math.max(Math.round(width), MIN_PANE_WIDTH), max);
}

export type PaneDirection = "right-pane" | "left-pane";

/** Reads the persisted width, falling back to `initial` when absent,
 * malformed or the storage is unreadable. */
function storedWidth(storageKey: string | undefined, initial: number): number {
  if (!storageKey) return initial;
  try {
    const raw = window.localStorage.getItem(storageKey);
    if (raw === null) return initial;
    const parsed = Number(raw);
    return Number.isFinite(parsed) ? parsed : initial;
  } catch {
    return initial;
  }
}

function persistWidth(storageKey: string | undefined, width: number): void {
  if (!storageKey) return;
  try {
    window.localStorage.setItem(storageKey, String(width));
  } catch {
    // Unreadable storage — the width stays session-only.
  }
}

export interface ResizableWidth {
  width: number;
  /** Spread onto the drag handle (the pane's free edge). */
  onPointerDown: (event: { clientX: number }) => void;
  /** True between pointerdown and pointerup — the pane drops its width
   * transition while this is on, or the drag fights the animation. */
  dragging: boolean;
}

export function useResizableWidth({
  initial,
  direction,
  storageKey,
}: {
  initial: number;
  direction: PaneDirection;
  /** Opt-in persistence (e.g. "klepai.detailsWidth"). */
  storageKey?: string;
}): ResizableWidth {
  const [width, setWidth] = useState(() =>
    clampPaneWidth(storedWidth(storageKey, initial), window.innerWidth),
  );
  const [dragging, setDragging] = useState(false);
  // The drag anchor: where the pointer grabbed and how wide the pane was.
  const anchor = useRef<{ x: number; width: number } | null>(null);

  const onPointerDown = useCallback((event: { clientX: number }) => {
    anchor.current = { x: event.clientX, width: widthRef.current };
    setDragging(true);
  }, []);

  // The current width travels by ref so the document-level listener never
  // needs re-attachment (a stale closure would drag from the stale width).
  const widthRef = useRef(width);
  widthRef.current = width;

  useEffect(() => {
    if (!dragging) return;

    const onMove = (event: PointerEvent) => {
      const start = anchor.current;
      if (start === null) return;
      const delta =
        direction === "right-pane" ? start.x - event.clientX : event.clientX - start.x;
      setWidth(clampPaneWidth(start.width + delta, window.innerWidth));
    };
    const onUp = () => {
      setDragging(false);
      anchor.current = null;
      persistWidth(storageKey, widthRef.current);
    };

    document.addEventListener("pointermove", onMove);
    document.addEventListener("pointerup", onUp);
    return () => {
      document.removeEventListener("pointermove", onMove);
      document.removeEventListener("pointerup", onUp);
    };
  }, [dragging, direction, storageKey]);

  return { width, onPointerDown, dragging };
}
