import { describe, expect, it } from "vitest";
import fs from "node:fs";
import os from "node:os";
import path from "node:path";
import { execFileSync } from "node:child_process";
import {
  buildUpdaterFeed,
  parseTag,
  FEED_PLATFORMS,
} from "./build-updater-feed.mjs";

// Issue #58 — the updater feed merge (app/scripts/build-updater-feed.mjs).
//
// The public interface is buildUpdaterFeed (the workflow reaches it through
// the CLI wrapper). Three build jobs each contribute one fragment; this
// merge is the only place that sees all signatures, so its refusals ARE the
// safety net: a feed with a wrong asset name or an empty signature would
// pass the check endpoint and then brick the app's verification step.
//
// Assumptions encoded here (stated before the batch tests):
//  - A fragment is exactly one of {platform, asset, signature} (signed) or
//    {platform, skipped: true} (built unsigned) — nothing else.
//  - The feed's shape is the Tauri updater manifest: version (tag minus v),
//    notes, pub_date, platforms keyed by the plugin's platform strings.
//  - URLs point at the versioned release assets (never the version-less
//    landing aliases — those move on every release; a pinned feed entry
//    must stay valid for the version it names).
//  - Zero signed entries = no feed at all (graceful no-op, exit 0, no file).
//  - NOT tested here: the real plugin round-trip, the CI wiring itself
//    (verified by the release run's own logs — HITL), deb/rpm (out of the
//    feed by design).

const signed = (platform, asset, signature = `sig-${platform}`) => ({
  platform,
  asset,
  signature,
});
const skipped = (platform) => ({ platform, skipped: true });

const allSigned = [
  signed("darwin-aarch64", "Klepai.app.tar.gz"),
  signed("windows-x64", "Klepai_0.1.2_x64-setup.exe"),
  signed("linux-x86_64", "Klepai_0.1.2_amd64.AppImage"),
];

describe("buildUpdaterFeed — issue #58 (updater feed merge)", () => {
  it("merges three signed platforms into one complete feed", () => {
    const feed = buildUpdaterFeed({
      tag: "v0.1.2",
      notes: "Release v0.1.2",
      pubDate: "2026-12-13T00:00:00.000Z",
      fragments: allSigned,
    });
    expect(feed).not.toBeNull();
    expect(feed.version).toBe("0.1.2");
    expect(Object.keys(feed.platforms).sort()).toEqual([...FEED_PLATFORMS].sort());
    expect(feed.platforms["darwin-aarch64"]).toEqual({
      signature: "sig-darwin-aarch64",
      url: "https://github.com/CrystalPlatforms/klepai/releases/download/v0.1.2/Klepai.app.tar.gz",
    });
    expect(feed.platforms["windows-x64"].url).toBe(
      "https://github.com/CrystalPlatforms/klepai/releases/download/v0.1.2/Klepai_0.1.2_x64-setup.exe",
    );
    expect(feed.platforms["linux-x86_64"].url).toBe(
      "https://github.com/CrystalPlatforms/klepai/releases/download/v0.1.2/Klepai_0.1.2_amd64.AppImage",
    );
  });

  it("points every URL at the versioned release assets, never the aliases", () => {
    // The landing aliases (klepai_x64-setup.exe etc.) move with every
    // release; a feed entry must pin the versioned file it was built for.
    const feed = buildUpdaterFeed({
      tag: "v0.2.0",
      fragments: [
        signed("windows-x64", "Klepai_0.2.0_x64-setup.exe"),
      ],
    });
    expect(feed.platforms["windows-x64"].url).toContain("/download/v0.2.0/");
    expect(feed.platforms["windows-x64"].url).not.toContain("klepai_x64-setup.exe");
  });

  it("drops skipped platforms but keeps the signed ones", () => {
    // Mixed reality: the secret exists, so macOS and Windows sign, but a
    // Linux build raced unsigned — the feed carries exactly two entries.
    const feed = buildUpdaterFeed({
      tag: "v0.1.2",
      fragments: [...allSigned.slice(0, 2), skipped("linux-x86_64")],
    });
    expect(Object.keys(feed.platforms)).toEqual([
      "darwin-aarch64",
      "windows-x64",
    ]);
  });

  it("publishes no feed at all when every platform built unsigned", () => {
    // The no-signing-secret state stays a graceful no-op — exactly what the
    // macOS-only flow did before this issue.
    const feed = buildUpdaterFeed({
      tag: "v0.1.2",
      fragments: FEED_PLATFORMS.map(skipped),
    });
    expect(feed).toBeNull();
  });

  it("fills notes and pub_date when the workflow does not pass them", () => {
    const feed = buildUpdaterFeed({ tag: "v0.1.2", fragments: allSigned });
    expect(feed.notes).toBe("Release v0.1.2");
    expect(new Date(feed.pub_date).toString()).not.toBe("Invalid Date");
  });

  it("refuses a fragment whose asset does not match the expected updater artifact", () => {
    // A stale or renamed bundle must fail the merge loudly — a feed pointing
    // at the wrong file is worse than no feed.
    expect(() =>
      buildUpdaterFeed({
        tag: "v0.1.2",
        fragments: [signed("windows-x64", "Klepai_0.1.1_x64-setup.exe")],
      }),
    ).toThrow(/does not match/);
  });

  it("refuses an empty signature — the updater would refuse every install", () => {
    for (const bad of [
      signed("darwin-aarch64", "Klepai.app.tar.gz", ""),
      signed("darwin-aarch64", "Klepai.app.tar.gz", "   "),
      { platform: "darwin-aarch64", asset: "Klepai.app.tar.gz" },
    ]) {
      expect(() =>
        buildUpdaterFeed({ tag: "v0.1.2", fragments: [bad] }),
      ).toThrow(/signature/i);
    }
  });

  it("refuses duplicate fragments for one platform", () => {
    expect(() =>
      buildUpdaterFeed({
        tag: "v0.1.2",
        fragments: [...allSigned, signed("windows-x64", "Klepai_0.1.2_x64-setup.exe")],
      }),
    ).toThrow(/Duplicate/);
  });

  it("refuses unknown platform keys — the plugin matches exact strings", () => {
    expect(() =>
      buildUpdaterFeed({
        tag: "v0.1.2",
        fragments: [signed("win64", "Klepai_0.1.2_x64-setup.exe")],
      }),
    ).toThrow(/Unknown feed platform/);
  });

  it("refuses a malformed tag", () => {
    for (const tag of ["0.1.2", "v0.1", "v0.1.2-beta", "", null]) {
      expect(() => parseTag(tag)).toThrow(/vX\.Y\.Z/);
    }
    expect(parseTag("v1.2.3")).toBe("1.2.3");
  });

  it("refuses an empty fragment set — a silent missing job must not look like a skipped feed", () => {
    // Fragments all-skipped is a legitimate state; NO fragments means a
    // build job never wrote its vote — that is a workflow bug and fails.
    expect(() =>
      buildUpdaterFeed({ tag: "v0.1.2", fragments: [] }),
    ).toThrow(/No fragments/);
  });
});

describe("build-updater-feed CLI", () => {
  const script = path.join(import.meta.dirname, "build-updater-feed.mjs");

  function runCli(fragments, tag = "v0.1.2") {
    const dir = fs.mkdtempSync(path.join(os.tmpdir(), "klepai-feed-"));
    for (const [name, content] of Object.entries(fragments)) {
      fs.writeFileSync(path.join(dir, name), JSON.stringify(content));
    }
    const out = path.join(dir, "latest.json");
    execFileSync(process.execPath, [script, dir, tag, out]);
    return { out, exists: fs.existsSync(out), dir };
  }

  it("writes latest.json for a signed set and no file at all when everything skipped", () => {
    const ok = runCli({
      "feed-fragment-darwin-aarch64.json": signed(
        "darwin-aarch64",
        "Klepai.app.tar.gz",
      ),
      "feed-fragment-windows-x64.json": skipped("windows-x64"),
      "feed-fragment-linux-x86_64.json": skipped("linux-x86_64"),
    });
    expect(ok.exists).toBe(true);
    expect(JSON.parse(fs.readFileSync(ok.out, "utf8")).platforms).toHaveProperty(
      "darwin-aarch64",
    );

    const none = runCli({
      "feed-fragment-darwin-aarch64.json": skipped("darwin-aarch64"),
      "feed-fragment-windows-x64.json": skipped("windows-x64"),
      "feed-fragment-linux-x86_64.json": skipped("linux-x86_64"),
    });
    // The workflow skips the upload when the file is absent — the CLI must
    // exit 0 (execFileSync above would have thrown otherwise) and leave no file.
    expect(none.exists).toBe(false);
  });
});
