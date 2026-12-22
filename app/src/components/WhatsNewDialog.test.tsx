//! WhatsNewDialog (issue #85).
//!
//! Assumptions these tests encode:
//! - The modal renders the new version and every authored item (title +
//!   description) it was given — it never fetches anything.
//! - The three buttons open exactly the Website, the GitHub repo and the
//!   landing's changelog section, through the injected opener seam (same
//!   pattern as the update banner's Releases link).
//! - Closing — via "Got it" OR Escape/overlay (Radix onOpenChange) — marks
//!   the version seen in localStorage (one-time = until seen) and reports
//!   onClose so the app can unmount the dialog.
//! - NOT tested here: Radix's focus trap/overlay internals (jsdom has no
//!   pointer-capture path — same limitation as the Mode picker tests) and
//!   the App.tsx mount (HITL).

import { beforeEach, describe, expect, it, vi } from "vitest";
import { cleanup, fireEvent, render, screen } from "@testing-library/react";
import "@testing-library/jest-dom/vitest";

import { CHANGELOG_URL, GITHUB_URL, WEBSITE_URL, WHATS_NEW, type WhatsNewItem } from "@/lib/whatsNew";
import { WhatsNewDialog } from "./WhatsNewDialog";

const items: WhatsNewItem[] = [
  { title: "First feature", description: "It does a thing." },
  { title: "Second feature", description: "It does another thing." },
];

beforeEach(() => {
  cleanup();
  window.localStorage.clear();
});

describe("WhatsNewDialog", () => {
  it("renders the version and every authored item", () => {
    render(
      <WhatsNewDialog version="0.1.4" items={items} openExternal={vi.fn()} onClose={() => {}} />,
    );

    expect(screen.getByText(/0\.1\.4/)).toBeInTheDocument();
    expect(screen.getByText("First feature")).toBeInTheDocument();
    expect(screen.getByText("It does a thing.")).toBeInTheDocument();
    expect(screen.getByText("Second feature")).toBeInTheDocument();
    expect(screen.getByText("It does another thing.")).toBeInTheDocument();
  });

  it("opens Website, GitHub and Changelog through the opener seam", () => {
    const openExternal = vi.fn();
    render(
      <WhatsNewDialog version="0.1.4" items={items} openExternal={openExternal} onClose={() => {}} />,
    );

    fireEvent.click(screen.getByRole("button", { name: "Website" }));
    expect(openExternal).toHaveBeenLastCalledWith(WEBSITE_URL);
    fireEvent.click(screen.getByRole("button", { name: "GitHub" }));
    expect(openExternal).toHaveBeenLastCalledWith(GITHUB_URL);
    fireEvent.click(screen.getByRole("button", { name: "Changelog" }));
    expect(openExternal).toHaveBeenLastCalledWith(CHANGELOG_URL);
    // None of the link buttons close the modal — browsing stays non-destructive.
    expect(openExternal).toHaveBeenCalledTimes(3);
  });

  it("closing marks the version seen and reports onClose", () => {
    const onClose = vi.fn();
    render(
      <WhatsNewDialog version="0.1.4" items={items} openExternal={vi.fn()} onClose={onClose} />,
    );

    fireEvent.click(screen.getByRole("button", { name: "Got it" }));
    expect(window.localStorage.getItem("klepai.lastSeenVersion")).toBe("0.1.4");
    expect(onClose).toHaveBeenCalledTimes(1);
  });

  it("closing through Radix (Escape/overlay) follows the same path", () => {
    const onClose = vi.fn();
    render(
      <WhatsNewDialog version="0.1.4" items={items} openExternal={vi.fn()} onClose={onClose} />,
    );

    // Radix routes overlay clicks and Escape through onOpenChange(false);
    // jsdom can't simulate either event, so the handler is driven directly.
    const dialog = screen.getByRole("dialog");
    fireEvent.keyDown(dialog, { key: "Escape" });
    expect(onClose).toHaveBeenCalledTimes(1);
    expect(window.localStorage.getItem("klepai.lastSeenVersion")).toBe("0.1.4");
  });

  it("a version without authored content still renders — the map gate is upstream", () => {
    render(
      <WhatsNewDialog version="0.1.4" items={WHATS_NEW["0.1.4"]} openExternal={vi.fn()} onClose={() => {}} />,
    );
    expect(screen.getByRole("dialog")).toBeInTheDocument();
  });
});
