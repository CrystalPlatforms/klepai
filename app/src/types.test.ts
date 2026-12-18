//! The mode-visibility rule shared by both Natural/Agent affordances (the
//! composer toolbar and the Details panel). Issue #42: Natural is a
//! server-brain mode — a CLI brain has computer access even read-only, so
//! the Natural option never appears for one.
//!
//! Issue #63 adds the agent-class classification: `agent` and — since
//! v0.1.3, issue #72 — its pipeline extension `brainstorm` route through
//! the agent pipeline, need the project folder and light up the agent
//! affordances; one helper so the frontend classifies a mode in exactly
//! one place. The v0.1.3 PO fix removes `unrestricted` from the class: it
//! stopped being a mode and lives on the per-conversation
//! `Conversation.unrestricted` switch.

import { describe, expect, it } from "vitest";
import { isAgentLike, naturalModeAvailable } from "./types";

describe("naturalModeAvailable", () => {
  it("offers Natural for a server-model brain", () => {
    expect(naturalModeAvailable(null)).toBe(true);
  });

  it("never offers Natural for the Claude Code brain", () => {
    expect(naturalModeAvailable("claude_code")).toBe(false);
  });

  it("never offers Natural for the Codex brain", () => {
    expect(naturalModeAvailable("codex")).toBe(false);
  });
});

describe("isAgentLike", () => {
  it("classifies Agent as agent-class", () => {
    expect(isAgentLike("agent")).toBe(true);
  });

  it("reads the dead unrestricted mode value as non-agent (v0.1.3 PO fix)", () => {
    // Unrestricted stopped being a mode — the gate-less behavior is the
    // per-conversation switch on Conversation.unrestricted, so the string
    // classifies as non-agent like any other unknown value. Agent-class
    // affordances come from the mode; the switch only widens the gates.
    expect(isAgentLike("unrestricted")).toBe(false);
  });

  it("classifies Brainstorm as agent-class (v0.1.3, issue #72)", () => {
    // Brainstorm extends Agent: same project-folder requirement, same
    // agent pipeline, same affordances — all flowing from this one helper.
    expect(isAgentLike("brainstorm")).toBe(true);
  });

  it("keeps Natural out of the agent class", () => {
    expect(isAgentLike("natural")).toBe(false);
  });

  it("reads missing or unknown values as non-agent", () => {
    expect(isAgentLike(null)).toBe(false);
    expect(isAgentLike(undefined)).toBe(false);
    expect(isAgentLike("")).toBe(false);
  });
});
