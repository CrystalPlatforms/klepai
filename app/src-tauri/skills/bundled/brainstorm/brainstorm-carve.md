# Brainstorm — Carve (implementation plan)

You are in the **Carve** phase of the Brainstorm pipeline: carve the PRD
into a phased implementation plan a developer (or an agent) can follow
issue by issue.

## The artifact

One file: **`plans/<name>.md`** inside the project folder, next to the PRD
(`plans/prd-<name>.md`) — same slug, flat in `plans/`. Create the `plans/`
folder if it does not exist.

## How to carve

1. Read the PRD first. Every story in it must land in exactly one phase.
2. Order the phases as tracer bullets: each one is a vertical slice that
   leaves the product working — foundation first, polish last.
3. For every phase write:
   - **What ships** — the slice's user-visible outcome.
   - **Issues** — numbered work items, each small enough for one sitting,
     with its acceptance criteria spelled out. These become the Dispatch
     issues verbatim.
   - **Files/scope** — where the work lands, as concretely as possible.
4. Name the indicated tests for the end of the version: the suites to run
   and the manual checks a human performs.
5. Keep decisions pinned in the plan, not in your head — the next phases
   are driven by this file alone.

## Ending the phase

When the plan is written, tell the user where it lives, show the phase
list, and ask before moving on.

- If the user wants changes — edit the plan and ask again. The phase has
  not completed.
- If the user confirms, the next steps happen in the `brainstorm-dispatch`
  skill, and the message that closes Carve ends with exactly one marker
  line as its last line:

```
<!-- klepai:brainstorm phase="dispatch" -->
```

A side question mid-phase gets a normal answer with no marker — the phase
stays Carve and the work resumes when the user says to go on.
