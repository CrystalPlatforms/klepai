import { describe, expect, it } from "vitest";
import fs from "node:fs";
import path from "node:path";
import { fileURLToPath } from "node:url";
import { JSDOM } from "jsdom";

// Issue #59 — the privacy policy page (privacy.html, landing root).
//
// The public interface under test is `privacy.html` exactly as Cloudflare
// Pages will serve it (Pages root = repo root, no build step). The
// Microsoft Store listing links this URL, so the page's stability rules
// are load-bearing:
//
// Assumptions encoded here (stated before the batch tests):
//  - One URL serves BOTH languages (issue AC: "URL renders both language
//    versions"): the English document renders by default, the Polish one
//    is present in the same HTML behind the toggle; without JS both render
//    stacked (the `hidden` attribute is only flipped by the script).
//  - SEO.md page rules: unique title (50–60 chars), meta description
//    (150–160), canonical URL, the three Open Graph tags. og:image reuses
//    the brand fallback (the page has no image of its own).
//  - The page's own claim — "make no third-party requests at all" — is
//    enforced here as ZERO external scripts, images and stylesheet links.
//    The same claim's other half (no browser storage) is enforced by the
//    toggle test: the language choice must NOT persist.
//  - The controller identity (Crystal Platforms, Poland) and the contact
//    route (crystalstudio200@gmail.com — the publisher's route already
//    published in umux's policy) appear in both languages — the policy is
//    void without a reachable controller.
//  - The substance mirrors the inventory (plans/privacy-inventory.md):
//    the two automatic app requests (CounterAPI launch count, GitHub
//    update check) and the site's single source (Cloudflare). Every claim
//    traces to real behavior (LEGAL.md hard rule 1).
//  - Boundary: intentionally NOT tested — the real Cloudflare deployment,
//    and the visual rendering (HITL by the owner; landing changes are
//    shown before any push).

const here = path.dirname(fileURLToPath(import.meta.url));
const html = fs.readFileSync(path.join(here, "privacy.html"), "utf8");

const parse = (): Document => new DOMParser().parseFromString(html, "text/html");

const indexHtml = fs.readFileSync(path.join(here, "index.html"), "utf8");

// The page with its inline script executed, for the toggle behavior.
const pageWithScripts = (): Document =>
    new JSDOM(html, {
        runScripts: "dangerously",
        url: "https://klepai.pages.dev/privacy.html",
    }).window.document;

describe("klepai privacy policy page (Issue #59)", () => {
    it("carries unique, page-specific SEO metadata (SEO.md rules)", () => {
        // Title 50–60 chars per SEO.md, a dedicated description (never the
        // homepage's), canonical to the stable URL the Store listing links.
        const doc = parse();
        const title = doc.querySelector("title")?.textContent ?? "";
        expect(title).toMatch(/privacy/i);
        expect(title).toMatch(/klepai/i);
        expect(
            title.length,
            `title should be 50-60 characters, got ${title.length}: "${title}"`,
        ).toBeGreaterThanOrEqual(50);
        expect(title.length).toBeLessThanOrEqual(60);
        const description =
            doc.querySelector('meta[name="description"]')?.getAttribute("content") ?? "";
        expect(
            description.length,
            `meta description should be 150-160 characters, got ${description.length}`,
        ).toBeGreaterThanOrEqual(150);
        expect(description.length).toBeLessThanOrEqual(160);
        expect(
            doc.querySelector('link[rel="canonical"]')?.getAttribute("href"),
        ).toBe("https://klepai.pages.dev/privacy.html");
        // The three OG tags are the whole share card (SEO.md).
        expect(doc.querySelector('meta[property="og:title"]')?.getAttribute("content")).toMatch(
            /privacy/i,
        );
        expect(
            doc.querySelector('meta[property="og:description"]')?.getAttribute("content"),
        ).toBeTruthy();
        expect(doc.querySelector('meta[property="og:image"]')?.getAttribute("content")).toBe(
            "https://klepai.pages.dev/assets/transparent/klepai-sign-trans.png",
        );
        expect(doc.querySelector('meta[name="twitter:card"]')?.getAttribute("content")).toBe(
            "summary_large_image",
        );
    });

    it("renders both language versions on one URL", () => {
        // The AC: "URL renders both language versions". English first (the
        // site's language), Polish behind it — both present in the served
        // HTML, marked with their own lang attributes.
        const doc = parse();
        const en = doc.querySelector("#doc-en");
        const pl = doc.querySelector("#doc-pl");
        expect(en, "English document missing").toBeTruthy();
        expect(pl, "Polish document missing").toBeTruthy();
        expect(en?.getAttribute("lang")).toBe("en");
        expect(pl?.getAttribute("lang")).toBe("pl");
        const enText = en?.textContent ?? "";
        const plText = pl?.textContent ?? "";
        // Each language mirrors the full structure: who we are, the app
        // table, the website table, lawful basis, rights, transfers,
        // contact.
        for (const section of [
            /short version/i,
            /who is responsible/i,
            /what the Klepai app processes/i,
            /what this website processes/i,
            /lawful basis/i,
            /your rights/i,
            /international transfers/i,
            /contact/i,
        ]) {
            expect(enText, `EN section missing: ${section}`).toMatch(section);
        }
        for (const section of [
            /W skrócie/,
            /Kto jest odpowiedzialny/,
            /Co przetwarza aplikacja Klepai/,
            /Co przetwarza ta strona/,
            /podstawa prawna/,
            /Twoje prawa/,
            /poza EOG/,
            /Kontakt/,
        ]) {
            expect(plText, `PL section missing: ${section}`).toMatch(section);
        }
    });

    it("toggles between the languages and back, EN by default", () => {
        // The site's language (EN) renders first; one click swaps to PL and
        // the html lang attribute follows (assistive tech must know).
        const doc = pageWithScripts();
        const enBtn = doc.querySelector("#btn-en");
        const plBtn = doc.querySelector("#btn-pl");
        expect(enBtn?.getAttribute("aria-pressed")).toBe("true");
        expect(doc.querySelector("#doc-en")?.hidden).toBe(false);
        expect(doc.querySelector("#doc-pl")?.hidden).toBe(true);

        plBtn!.click();
        expect(doc.querySelector("#doc-en")?.hidden).toBe(true);
        expect(doc.querySelector("#doc-pl")?.hidden).toBe(false);
        expect(plBtn?.getAttribute("aria-pressed")).toBe("true");
        expect(doc.documentElement.getAttribute("lang")).toBe("pl");

        enBtn!.click();
        expect(doc.querySelector("#doc-pl")?.hidden).toBe(true);
        expect(doc.documentElement.getAttribute("lang")).toBe("en");
    });

    it("keeps the language choice stateless — no cookie, no storage", () => {
        // The policy claims zero browser storage; the page must not undercut
        // its own text. The toggle script may not CALL the storage or
        // cookie APIs (usage-shaped match, so even a comment naming the API
        // cannot satisfy the bad case).
        const script = [...(parse().querySelectorAll("script") ?? [])]
            .map((s) => s.textContent ?? "")
            .join("\n");
        expect(script).not.toMatch(
            /localStorage\.(get|set|remove)Item|sessionStorage\.(get|set|remove)Item|document\.cookie\s*=/,
        );
    });

    it("makes no third-party requests at all", () => {
        // The page's own text promises this ("make no third-party requests
        // at all") — the claim is enforced as structure: no external script,
        // stylesheet or image. The favicon and the logo are same-origin
        // assets served by the same Pages domain.
        const doc = parse();
        expect(
            [...doc.querySelectorAll("script[src]")],
            "no external script may load",
        ).toHaveLength(0);
        for (const img of [...doc.querySelectorAll("img")]) {
            const src = img.getAttribute("src") ?? "";
            expect(src.startsWith("http"), `external image: ${src}`).toBe(false);
        }
        for (const link of [...doc.querySelectorAll("link")]) {
            const href = link.getAttribute("href") ?? "";
            if (link.getAttribute("rel") === "canonical") continue;
            expect(href.startsWith("http"), `external link element: ${href}`).toBe(false);
        }
    });

    it("names the controller and a working contact route in both languages", () => {
        // LEGAL.md §1: a policy without a reachable controller is void. The
        // route is the publisher's mailbox (crystalstudio200@gmail.com,
        // already the contact in umux's policy); it must appear in EN and
        // PL, as a mailto a human can click.
        const doc = parse();
        const mailtos = [...doc.querySelectorAll('a[href="mailto:crystalstudio200@gmail.com"]')];
        expect(mailtos.length, "the contact route must appear in both languages").toBeGreaterThanOrEqual(4);
        for (const lang of ["#doc-en", "#doc-pl"]) {
            const text = doc.querySelector(lang)?.textContent ?? "";
            expect(text, `${lang} must name the publisher`).toMatch(/Crystal Platforms/);
            expect(text, `${lang} must carry the contact email`).toMatch(
                /crystalstudio200@gmail\.com/,
            );
            expect(text, `${lang} must state where the publisher is based`).toMatch(
                /Poland|Polsce/,
            );
        }
    });

    it("discloses exactly what the app and the site do — no more, no less", () => {
        // The policy's substance mirrors the inventory
        // (plans/privacy-inventory.md): the two automatic app requests
        // (CounterAPI launch count, GitHub update check), the local-only
        // categories, and the site's single request source (Cloudflare —
        // unlike umux, this site has no page-statistics script and no
        // badge images). Every claim traces to real behavior (LEGAL.md
        // hard rule 1).
        const text = (parse().body?.textContent ?? "").toLowerCase();
        expect(text).toMatch(/counterapi/);
        expect(text).toMatch(/github/);
        expect(text).toMatch(/cloudflare/);
        expect(text).toMatch(/ip address/);
        expect(text).toMatch(/local-first/);
        expect(text).toMatch(/signature/);
        // The effective date is pinned (a policy without one is unversioned).
        expect(text).toMatch(/13 december 2026|13 grudnia 2026/);
    });

    it("does not copy umux's website rows — this site has no GoatCounter, no badges", () => {
        // klepai's landing makes zero third-party requests; umux's uses
        // GoatCounter and shields.io. Copying those rows would describe
        // behaviour that does not exist here (LEGAL.md hard rule 1, the
        // mismatch IS the finding).
        const text = (parse().body?.textContent ?? "").toLowerCase();
        expect(text).not.toMatch(/goatcounter/);
        expect(text).not.toMatch(/shields\.io/);
    });

    it("is linked from the landing footer and listed in the sitemap", () => {
        // Issue ACs: footer link + README link + SEO.md sitemap rule
        // (regenerated when a route lands — this is the landing's first
        // sitemap, covering both routes).
        const index = new DOMParser().parseFromString(indexHtml, "text/html");
        const footerLinks = [...index.querySelectorAll("footer a")].map((a) =>
            a.getAttribute("href"),
        );
        expect(
            footerLinks.some((h) => h === "/privacy.html" || h?.endsWith("privacy.html")),
            "the landing footer must link the privacy policy",
        ).toBe(true);

        const readme = fs.readFileSync(path.join(here, "..", "README.md"), "utf8");
        expect(readme).toMatch(/privacy\.html/i);

        const sitemap = fs.readFileSync(path.join(here, "sitemap.xml"), "utf8");
        expect(sitemap).toContain("https://klepai.pages.dev/privacy.html");
        expect(sitemap).toContain("https://klepai.pages.dev/");
        const robots = fs.readFileSync(path.join(here, "robots.txt"), "utf8");
        expect(robots).toContain("Sitemap: https://klepai.pages.dev/sitemap.xml");
    });
});
