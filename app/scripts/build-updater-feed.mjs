// build-updater-feed — merges the per-platform updater feed fragments into
// the single latest.json the Tauri updater polls (issue #58).
//
// Why a script and not inline node -e: from this release on, THREE build
// jobs (macOS, Windows, Linux) each sign their own artifact on their own
// runner, and latest.json must carry all three platform entries at once.
// No single build job can see the others' signatures, so each job writes a
// small fragment artifact and this merge step is the only place that sees
// all of them.
//
// Deep module: a tiny surface (buildUpdaterFeed + the CLI wrapper) hiding
// the platform→asset naming, the release download URL shape and every
// validation rule. The workflow calls the CLI; tests call the exported
// function directly.
//
// Assumptions encoded by the tests:
//  - A fragment is exactly one of:
//      { platform, asset, signature } — a signed platform entry, or
//      { platform, skipped: true, reason? } — the job built unsigned.
//  - The asset name must match the expected Tauri v2 updater artifact for
//    that platform and version (a stale or mismatched file must fail the
//    merge loudly, never publish a feed pointing at the wrong bundle).
//  - The signature must be non-empty: a feed entry without a valid
//    signature would pass the check endpoint and then brick the app's
//    verification step — refusing it here is the last line of defense.
//    (Signature verification itself stays enforced by the updater plugin;
//    this script only refuses to PUBLISH an entry that cannot verify.)
//  - The tag must be a plain vX.Y.Z; the feed's version field is the tag
//    stripped of the v (the plugin compares semver strings).
//  - Zero signed entries (no signing secret anywhere) means NO feed at
//    all — the same graceful no-op the macOS-only flow had: the CLI
//    writes no file and the workflow skips the upload.
//  - NOT handled here: uploading to the release (workflow's job), the
//    updater plugin's own verification, deb/rpm (stay package-manager-
//    updated, per the issue).

import fs from "node:fs";
import path from "node:path";

export const RELEASES_BASE =
  "https://github.com/CrystalPlatforms/klepai/releases/download";

// The Tauri v2 updater artifact for each feed platform. The updater plugin
// matches feed keys to the running platform — these exact strings.
export const PLATFORM_ASSETS = {
  "darwin-aarch64": () => "Klepai.app.tar.gz",
  "windows-x64": (version) => `Klepai_${version}_x64-setup.exe`,
  "linux-x86_64": (version) => `Klepai_${version}_amd64.AppImage`,
};

export const FEED_PLATFORMS = Object.keys(PLATFORM_ASSETS);

// "v0.1.2" → "0.1.2"; anything else is refused (a malformed tag would
// publish a feed the plugin cannot semver-match).
export function parseTag(tag) {
  const match = /^v(\d+\.\d+\.\d+)$/.exec(tag ?? "");
  if (!match) {
    throw new Error(`Not a vX.Y.Z release tag: ${JSON.stringify(tag)}`);
  }
  return match[1];
}

function platformEntry(fragment, version, tag) {
  const expected = PLATFORM_ASSETS[fragment.platform](version);
  if (fragment.asset !== expected) {
    throw new Error(
      `Fragment ${fragment.platform}: asset "${fragment.asset}" does not match ` +
        `the expected updater artifact "${expected}" — refusing to publish a feed pointing at the wrong bundle`,
    );
  }
  if (typeof fragment.signature !== "string" || !fragment.signature.trim()) {
    throw new Error(
      `Fragment ${fragment.platform}: empty signature — the updater would refuse every install; not publishing`,
    );
  }
  return {
    signature: fragment.signature,
    url: `${RELEASES_BASE}/${tag}/${fragment.asset}`,
  };
}

// The merge. Fragments arrive in any order (three independent runners);
// the feed's platform keys make order irrelevant. Returns null when no
// platform signed — the caller (CLI) then writes no feed file at all.
export function buildUpdaterFeed({ tag, notes, pubDate, fragments }) {
  const version = parseTag(tag);
  const seen = new Set();
  const platforms = {};
  for (const fragment of fragments) {
    if (!fragment || typeof fragment.platform !== "string") {
      throw new Error(`Malformed fragment: ${JSON.stringify(fragment)}`);
    }
    if (!(fragment.platform in PLATFORM_ASSETS)) {
      throw new Error(
        `Unknown feed platform: ${fragment.platform} ` +
          `(expected one of ${FEED_PLATFORMS.join(", ")})`,
      );
    }
    if (seen.has(fragment.platform)) {
      throw new Error(`Duplicate fragment for ${fragment.platform}`);
    }
    seen.add(fragment.platform);
    if (fragment.skipped) continue;
    platforms[fragment.platform] = platformEntry(fragment, version, tag);
  }
  if (seen.size === 0) {
    throw new Error(
      `No fragments at all — expected one per build job: ${FEED_PLATFORMS.join(", ")}`,
    );
  }
  if (Object.keys(platforms).length === 0) {
    return null; // every platform built unsigned — no feed to publish
  }
  return {
    version,
    notes: notes ?? `Release ${tag}`,
    pub_date: pubDate ?? new Date().toISOString(),
    platforms,
  };
}

// --- CLI: node app/scripts/build-updater-feed.mjs <fragments-dir> <tag> <out> --

function main() {
  const [dir, tag, out] = process.argv.slice(2);
  if (!dir || !tag || !out) {
    console.error(
      "usage: node app/scripts/build-updater-feed.mjs <fragments-dir> <tag> <out.json>",
    );
    process.exit(2);
  }
  const fragments = fs
    .readdirSync(dir)
    .filter((name) => name.endsWith(".json"))
    .sort()
    .map((name) =>
      JSON.parse(fs.readFileSync(path.join(dir, name), "utf8")),
    );
  const feed = buildUpdaterFeed({
    tag,
    notes: `Release ${tag}`,
    pubDate: new Date().toISOString(),
    fragments,
  });
  if (!feed) {
    // Graceful no-op, exactly like the old unsigned macOS fallback: no
    // file, exit 0 — the workflow skips the upload when the file is gone.
    console.log("no signed platform entries — no updater feed to publish");
    return;
  }
  fs.writeFileSync(out, JSON.stringify(feed, null, 2));
  console.log(
    `latest.json written: ${feed.version}, platforms ${Object.keys(feed.platforms).join(", ")}`,
  );
}

// Only run the CLI when executed directly — importing tests get the pure
// function without side effects.
if (process.argv[1] && import.meta.url.endsWith(path.basename(process.argv[1]))) {
  main();
}
