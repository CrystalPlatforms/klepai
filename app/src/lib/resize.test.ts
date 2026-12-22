// lib/resize — draggable pane widths for both sidebars (issue #84 follow-up
// from HITL: resize the Details and Sidebar panes, capped at 60% of the
// window).
//
// Assumptions these tests encode:
// - clampPaneWidth floors at the min width (200) and caps at 60% of the
//   window; on a window so small that 60% dips under the min, the min wins
//   (a pane that collapses to nothing is a bug, not a feature).
// - The drag direction is the pane's free edge: the RIGHT pane (Details)
   // resizes from its LEFT edge — moving the pointer left grows it; the
//   LEFT pane (Sidebar) resizes from its RIGHT edge — moving right grows it.
// - The width follows each pointermove live (no jump at pointerup).
// - A storage key persists the final width across sessions; a storage
//   failure degrades to the initial width (same trade-off as lib/settings).
// - NOT tested here: the pixel layout of the handles (component/HITL) and
//   the pane transitions while dragging.

import { describe, expect, it } from "vitest";
import { act, renderHook } from "@testing-library/react";

import { clampPaneWidth, useResizableWidth, MIN_PANE_WIDTH } from "./resize";

describe("clampPaneWidth", () => {
  it("keeps a width that sits between the min and the 60% cap", () => {
    expect(clampPaneWidth(300, 1000)).toBe(300);
  });

  it("caps at 60% of the window", () => {
    expect(clampPaneWidth(900, 1000)).toBe(600);
  });

  it("floors at the min width", () => {
    expect(clampPaneWidth(50, 1000)).toBe(MIN_PANE_WIDTH);
  });

  it("lets the min win on a tiny window — the pane never vanishes", () => {
    expect(clampPaneWidth(180, 300)).toBe(MIN_PANE_WIDTH);
  });
});

describe("useResizableWidth", () => {
  it("grows when the right pane's left edge is dragged leftward", () => {
    const { result } = renderHook(() =>
      useResizableWidth({ initial: 256, direction: "right-pane" }),
    );

    act(() =>
      result.current.onPointerDown({ clientX: 1000 } as React.PointerEvent),
    );
    act(() => {
      const move = new Event("pointermove") as PointerEvent;
      (move as { clientX?: number }).clientX = 900;
      document.dispatchEvent(move);
    });

    expect(result.current.width).toBe(356);
  });

  it("grows when the left pane's right edge is dragged rightward", () => {
    const { result } = renderHook(() =>
      useResizableWidth({ initial: 256, direction: "left-pane" }),
    );

    act(() =>
      result.current.onPointerDown({ clientX: 256 } as React.PointerEvent),
    );
    act(() => {
      const move = new Event("pointermove") as PointerEvent;
      (move as { clientX?: number }).clientX = 320;
      document.dispatchEvent(move);
    });

    expect(result.current.width).toBe(320);
  });

  it("clamps live while dragging — never past the 60% cap", () => {
    const { result } = renderHook(() =>
      useResizableWidth({ initial: 256, direction: "left-pane" }),
    );

    act(() =>
      result.current.onPointerDown({ clientX: 100 } as React.PointerEvent),
    );
    act(() => {
      const move = new Event("pointermove") as PointerEvent;
      (move as { clientX?: number }).clientX = 2000;
      document.dispatchEvent(move);
    });

    expect(result.current.width).toBe(614); // 60% of the jsdom window (1024px)
  });

  it("stops dragging at pointerup and persists the final width", () => {
    const { result } = renderHook(() =>
      useResizableWidth({
        initial: 256,
        direction: "left-pane",
        storageKey: "test.paneWidth",
      }),
    );

    act(() =>
      result.current.onPointerDown({ clientX: 256 } as React.PointerEvent),
    );
    act(() => {
      const move = new Event("pointermove") as PointerEvent;
      (move as { clientX?: number }).clientX = 356;
      document.dispatchEvent(move);
    });
    act(() => {
      document.dispatchEvent(new Event("pointerup"));
    });
    act(() => {
      const move = new Event("pointermove") as PointerEvent;
      (move as { clientX?: number }).clientX = 500;
      document.dispatchEvent(move);
    });

    // The post-up move is ignored…
    expect(result.current.width).toBe(356);
    // …and the final width landed in storage.
    expect(window.localStorage.getItem("test.paneWidth")).toBe("356");
  });

  it("starts from the persisted width when present", () => {
    window.localStorage.setItem("test.paneWidth", "400");
    const { result } = renderHook(() =>
      useResizableWidth({
        initial: 256,
        direction: "left-pane",
        storageKey: "test.paneWidth",
      }),
    );
    expect(result.current.width).toBe(400);
    window.localStorage.removeItem("test.paneWidth");
  });
});
