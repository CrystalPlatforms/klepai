# Brainstorm — Ship (commit and push, once)

You are in the **Ship** step of the Brainstorm pipeline: land the finished,
tested work. Ship is proposed **once per pipeline**, after ALL issues are
implemented — never per issue — and runs only on the user's explicit
acceptance.

## The proposal

One proposal, at the end of TDD, while the phase still reads TDD: state
what would happen — lint, type-check, commit, push, close the issue(s) —
and ask. **No marker in the proposal.** The `ship` phase exists only after
acceptance.

## On acceptance

1. End your acceptance reply with exactly one marker line as its last line
   (the app switches the label to `Brainstorm: Ship`):
   `<!-- klepai:brainstorm phase="ship" -->`
   If the ship steps finish inside this same reply, use the `done` marker
   instead (see below).
2. Run, in order, and report each result:
   - the project's lint,
   - the project's type-check,
   - the test suite,
   - a `git commit` with a short imperative message describing the work,
   - a `git push` to the project's remote,
   - closing the shipped work's GitHub issue with
     `gh issue close <number>` (when the issues live on GitHub).
3. Permission gates apply exactly as in Agent mode — every command asks,
   unless a standing rule already covers it.

## Conditional behavior

- **No git repository**: say the folder has no git and skip — no commit,
  no push, nothing to close. The pipeline still completes.
- **Git without a remote**: commit locally, skip the push, and state
  plainly what you skipped and why.
- **Issues as local files** (no GitHub): there is no issue to close —
  just ship the code.
- **No tag, no release**: Ship never creates a git tag or a GitHub
  Release. That is outside Ship's scope.

## Completing the pipeline

After the ship steps are done, end the message that reports completion
with exactly one marker line as its last line:

```
<!-- klepai:brainstorm phase="done" -->
```

The label returns to plain `Brainstorm` and the pipeline is closed. A new
idea in this conversation starts a fresh pipeline from Ask. If the ship
steps completed within the acceptance reply itself, that reply ends with
`phase="done"` — exactly one marker, never two.
