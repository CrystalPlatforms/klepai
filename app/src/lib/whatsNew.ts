// lib/whatsNew — the one-time "what's new" modal after an update (issue #85).
//
// After an update installs and the app relaunches, one modal announces what
// changed, with three buttons: Website, GitHub, Changelog. The trigger is a
// version change against the webview's localStorage (same trade-off as the
// notifications toggle in lib/settings.ts — presentation-only state,
// synchronous reads, survives restarts, degrades gracefully).
//
// The content is a hardcoded per-release map: every release that wants the
// modal adds its entry here in the same commit as the version bump (the
// landing changelog entry rides that commit too, so the two stay in step).
// A version without an entry shows no modal — a silent release stays silent.
// A first-ever launch (nothing seen yet) shows no modal either: this is an
// updater modal, not an onboarding one.

import { getVersion } from "@tauri-apps/api/app";

// --- The content ------------------------------------------------------------------

export interface WhatsNewItem {
  title: string;
  description: string;
}

/** Per-release announcements. Keys are app versions (no "v" prefix). */
export const WHATS_NEW: Record<string, WhatsNewItem[]> = {
  "0.1.4": [
    {
      title: "Your own MCP servers",
      description:
        "Connect MCP servers in Settings → MCPs — a local command or a remote URL (OAuth where required). Their tools join the built-in model in every mode, every call guarded by the same Allow/Deny flow.",
    },
    {
      title: "Terminal in the Details pane",
      description:
        "Open Details → Terminal to run shell commands right next to your chat — a real PTY running your login shell, with session tabs and Restart for a fresh one.",
    },
    {
      title: "Resizable sidebars",
      description:
        "Drag the edge of either sidebar to reshape the window — up to 60% of the screen, and the width stays after a restart.",
    },
    {
      title: "What's new after every update",
      description:
        "Klepai now announces its new features after an update — the very modal you are reading.",
    },
  ],
};

// --- The trigger --------------------------------------------------------------------

const LAST_SEEN_KEY = "klepai.lastSeenVersion";

/** The pure decision: items to announce, or null to stay quiet. */
export function whatsNewDue(
  currentVersion: string,
  lastSeenVersion: string | null,
): WhatsNewItem[] | null {
  if (lastSeenVersion === null) return null;
  if (lastSeenVersion === currentVersion) return null;
  return WHATS_NEW[currentVersion] ?? null;
}

/** Reads the version the modal last announced. */
export function lastSeenVersion(): string | null {
  try {
    return window.localStorage.getItem(LAST_SEEN_KEY);
  } catch {
    return null;
  }
}

/** Persists the announcement — called when the modal closes. A storage
 * failure keeps the session working; the modal politely returns after the
 * next restart instead of never showing again. */
export function markVersionSeen(version: string): void {
  try {
    window.localStorage.setItem(LAST_SEEN_KEY, version);
  } catch {
    // Unreadable storage — nothing to do.
  }
}

/** One app-start check: the app's version against the last-seen one.
 * Resolves the version together with the items (the dialog needs both) or
 * null to stay quiet. `getVersionFn` is the seam (the Tauri app API) —
 * tests inject a stub. */
export async function checkWhatsNew(
  getVersionFn: () => Promise<string> = getVersion,
): Promise<{ version: string; items: WhatsNewItem[] } | null> {
  const version = await getVersionFn().catch((error) => {
    console.error("[whatsNew] version lookup failed:", error);
    return null;
  });
  if (version === null) return null;
  const items = whatsNewDue(version, lastSeenVersion());
  return items === null ? null : { version, items };
}

// --- The links -----------------------------------------------------------------------

export const WEBSITE_URL = "https://klepai.pages.dev";
export const GITHUB_URL = "https://github.com/CrystalPlatforms/klepai";
/** The landing's changelog timeline sits in the roadmap section. */
export const CHANGELOG_URL = "https://klepai.pages.dev/#roadmap";
