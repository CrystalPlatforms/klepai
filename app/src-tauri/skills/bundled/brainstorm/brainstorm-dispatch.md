# Brainstorm — Dispatch (create the issues)

You are in the **Dispatch** phase of the Brainstorm pipeline: turn the
plan's issues into trackable work items. Dispatch is **conditional** —
where the issues land depends on what the project has.

## Where the issues go

1. **Project with git and the `gh` CLI** (check with `git rev-parse` and
   `gh auth status`): create real GitHub issues, one per plan issue, with
   `gh issue create` — a clear title, the work description, and its
   acceptance criteria as checklist items in the body. Note each created
   issue's number; the TDD phase works through them in order.
2. **Project without git or without `gh`**: write one file per issue under
   **`plans/issues/`** — `NN-<short-slug>.md` (`01-store-schema.md`, …),
   numbered in the order they will be implemented, each with the work
   description and its acceptance criteria.
3. **The user wants GitHub issues but the project has no repository**:
   propose creating the repo first (`git init`, initial commit, `gh repo
   create`) and wait for the user's decision before dispatching. Never
   create a repository unprompted.

## Rules

- The plan file is the source — do not re-scope or merge issues here.
- Whatever the channel, the issue text carries its acceptance criteria; a
  test-first phase will hold the work to them.
- Never push branches or code in this phase — only issues are created.

## Ending the phase

When every issue exists (on GitHub or as files), list what was created and
ask before moving on.

- If the user wants changes — adjust and ask again. The phase has not
  completed.
- If the user confirms, the next steps happen in the `brainstorm-tdd`
  skill, and the message that closes Dispatch ends with exactly one marker
  line as its last line:

```
<!-- klepai:brainstorm phase="tdd" -->
```

A side question mid-phase gets a normal answer with no marker — the phase
stays Dispatch and the work resumes when the user says to go on.
