// lib/whatsNew — the one-time "what's new" modal after an update (issue #85).
//
// Assumptions these tests encode:
// - The due decision is pure: the modal fires exactly when the app version
//   CHANGED since the last seen one (an update landed and the app
//   relaunched) AND we have authored content for the new version.
// - A FIRST launch (nothing seen yet) never shows the modal — it is an
//   updater modal, not an onboarding one; a fresh install's "what's new"
//   is the landing page's job.
// - The current version has no authored content → no modal (a silent
//   release shows nothing rather than an empty dialog).
// - Persistence rides the webview's localStorage (same trade-off as the
//   notifications toggle in lib/settings.ts): survives restarts, degrades
//   gracefully when storage is unavailable.
// - NOT tested here: the Tauri getVersion() round-trip (seamed, compile-
//   checked) and the dialog rendering (component tests + HITL).

import { describe, expect, it } from "vitest";

import { checkWhatsNew, whatsNewDue, WHATS_NEW } from "./whatsNew";

describe("whatsNewDue", () => {
  it("fires for a changed version that has authored content", () => {
    const items = whatsNewDue("0.1.4", "0.1.3");
    expect(items).toEqual(WHATS_NEW["0.1.4"]);
  });

  it("never fires on a first launch — no last-seen version yet", () => {
    expect(whatsNewDue("0.1.4", null)).toBeNull();
  });

  it("stays quiet when the version is unchanged", () => {
    expect(whatsNewDue("0.1.3", "0.1.3")).toBeNull();
  });

  it("stays quiet when the new version has no authored content", () => {
    expect(whatsNewDue("9.9.9", "0.1.3")).toBeNull();
  });
});

describe("checkWhatsNew", () => {
  it("returns the version together with the items — the dialog needs both", async () => {
    window.localStorage.setItem("klepai.lastSeenVersion", "0.1.3");
    const due = await checkWhatsNew(async () => "0.1.4");
    expect(due).toEqual({ version: "0.1.4", items: WHATS_NEW["0.1.4"] });
  });

  it("a failed version lookup stays quiet instead of crashing the start", async () => {
    const due = await checkWhatsNew(async () => {
      throw new Error("no app handle");
    });
    expect(due).toBeNull();
  });
});
