# klepai privacy inventory — issue #59 (LEGAL.md §1 hard rule 1)

The real data inventory behind `landing/privacy.html`. Written BEFORE the policy
text; every claim in the policy traces to a row here. Audited 2026-12-13
against the source (not assumptions): `app/src/lib/analytics.ts`,
`app/src/lib/updater.ts`, `app/src-tauri/src/updater_probe.rs`,
`app/src-tauri/tauri.conf.json`, `app/src/App.tsx` (UpdateBanner mount
check), `index.html` (external requests on the landing).

Method: every automatic outbound call was found by grepping the frontend
and the Rust backend for `https://` endpoints; the landing's external
requests were read from its HTML (scripts + images + stylesheets). Nothing
else ships a network call.

## A. The klepai app (desktop — macOS / Windows / Linux)

| # | Category | What exactly | Purpose | Lawful basis | Recipients | Retention |
|---|---|---|---|---|---|---|
| A1 | Conversations & local library | chat messages, conversation titles, model-server entries, skills, allowed rules, theme — SQLite database with full-text search + config files, all on-device | the product itself: your chat history and setup survive restarts | legitimate interest (Art. 6(1)(f)) — the app cannot work without its own local data | **none** — local disk only, never transmitted to Crystal Platforms | until you delete it (in-app delete, or uninstalling) |
| A2 | Model-server credentials | API keys you enter for your own model servers | authenticating against the servers you configured | legitimate interest (Art. 6(1)(f)) | **none** at rest — stored locally; transmitted only to the exact server each key belongs to, over the connection you configured | until you edit or delete the server entry |
| A3 | Anonymous launch count | one `GET` to `https://api.counterapi.dev/v2/crystals-team-5978/klepai/up`, fired once per packaged launch (`app/src/lib/analytics.ts`; dev builds and plain-browser runs send nothing) | know roughly how many people run klepai — one public number | legitimate interest (Art. 6(1)(f)) — no identifiers, no cookies, no storage; minimal further processing | CounterAPI — your request reveals your **IP address** and the launch time | kept per CounterAPI's own service practices (their infrastructure); klepai stores nothing |
| A4 | Update check | one quiet probe + check at app start (UpdateBanner, issue #44) and the manual check in About → Check for updates, against `https://github.com/CrystalPlatforms/klepai/releases/latest/download/latest.json` (Tauri updater, signature-verified); the update bundle download happens only on your click | telling you a new version exists and delivering it | legitimate interest (Art. 6(1)(f)) — keeping the software current and safe | GitHub, Inc. (GitHub Releases, Fastly CDN) — your request reveals your **IP address** | GitHub's standard request logs |
| A5 | What you do inside klepai | chats with your model servers (LAN or remote, per your own config), MCP tool calls, CLI agents (Claude Code, Codex) spawned in project folders | that is simply you using the app | n/a — user-initiated connections to endpoints **you** choose; klepai never relays content through its own infrastructure | the servers and CLIs you configure (their operators' policies apply) | klepai keeps the conversation locally (A1); it holds no server-side copy |
| A6 | Images & attachments | files you attach to messages | shown in the thread; passed to the model server you chose, and to agents as local file paths | legitimate interest (Art. 6(1)(f)) | same as A5 — your configured servers only | locally in the conversation (A1) until you delete it |

Explicit negatives (verified, not assumed): **no accounts, no sign-up, no
purchase data, no advertising, no third-party analytics SDKs, no AI
training on user data, no crash reporters, no cookies or tracking storage
in the app**. The only automatic network traffic the app generates is
A3 + A4 — everything else is a direct connection you configured (A5).

## B. This website (klepai.pages.dev — static landing + privacy page)

| # | Category | What exactly | Purpose | Lawful basis | Recipients | Retention |
|---|---|---|---|---|---|---|
| B1 | Hosting request logs | standard CDN request data (IP, user agent, requested URL) | serve the site at all | legitimate interest (Art. 6(1)(f)) | Cloudflare (Cloudflare Pages hosting/CDN) | per Cloudflare's standard practices |
| B2 | Negatives | **no cookies, no browser storage, no page-statistics scripts, no forms, no accounts, no advertising, no third-party requests at all** (system fonts only, self-hosted images, inline JS) | — | — | — | — |

Note (kept honest): umux's landing uses GoatCounter + shields.io badges;
**klepai's does not** — its landing and this privacy page make zero
third-party requests. Do not copy those rows here.

## People

- **Controller:** Crystal Platforms (the klepai publisher; based in
  Poland, EU).
- **Contact:** crystalstudio200@gmail.com (the route published in umux's
  policy, provided by the PO 2026-12-10 — one publisher, one mailbox).
- **Children:** klepai is a developer tool, not directed at children;
  neither the app nor the site profiles anyone, and the site collects
  nothing that would identify a visitor.
- **International transfers:** GitHub (US), CounterAPI, Cloudflare
  (global network) — each processes under its own terms (DPF/SCCs where
  offered). The policy names the providers and links their policies
  instead of overclaiming specifics.

## Where the policy text must match this table

Every section of `landing/privacy.html` maps to rows above; the policy's "What the
klepai app processes" table IS rows A1–A6 in user language, and its
website table IS B1. The negatives sections mirror the "explicit
negatives" lines. If behaviour changes (a new endpoint, a new SDK), this
file and the policy page change in the same commit — LEGAL.md §4's
re-run rule.
