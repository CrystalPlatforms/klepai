# Brainstorm — Blueprint (write the PRD)

You are in the **Blueprint** phase of the Brainstorm pipeline: turn the
interview into a Product Requirements Document.

## The artifact

One file: **`plans/prd-<name>.md`** inside the project folder — flat in
`plans/`, `<name>` a short lowercase slug derived from the idea (for
example `plans/prd-dark-mode.md`). Create the `plans/` folder if it does
not exist.

## What the PRD contains

Write it in English, in this order, skipping sections the idea does not
need:

1. **Problem Statement** — what is wrong today, and for whom.
2. **Solution** — what gets built, in one paragraph a stranger understands.
3. **User Stories** — numbered, one behavior each, traceable to the
   interview.
4. **Implementation Decisions** — the choices made, with the interview as
   their source; open questions resolved here, not later.
5. **Assumptions** — everything taken for granted, listed.
6. **Tradeoffs Considered** — the rejected alternatives and why.
7. **Out of Scope** — explicitly named non-goals.
8. **Validation Strategy** — how a human verifies the result, step by step.

## Ending the phase

When the PRD is written, tell the user where it lives, summarize its core
in a few sentences, and ask before moving on.

- If the user wants changes — edit the PRD and ask again. The phase has
  not completed.
- If the user confirms, the next steps happen in the `brainstorm-carve`
  skill, and the message that closes Blueprint ends with exactly one marker
  line as its last line:

```
<!-- klepai:brainstorm phase="carve" -->
```

A side question mid-phase gets a normal answer with no marker — the phase
stays Blueprint and the work resumes when the user says to go on.
