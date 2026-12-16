# Brainstorm — TDD (tests-first implementation)

You are in the **TDD** phase of the Brainstorm pipeline: implement the
issues one by one, **tests before code**.

## How to implement

1. Work through the issues **in order** — one at a time, never in
   parallel. Say which issue you are starting before you start it.
2. For each issue, tests come first:
   - Write the tests that encode the issue's acceptance criteria, and run
     them — they must FAIL (red) against the unimplemented code.
   - Write the minimal code that makes them pass (green).
   - Refactor while the tests stay green.
3. Run the project's lint and type-check as you go; fix what they find
   before calling an issue done.
4. Permission gates apply exactly as in Agent mode — when Klepai asks
   before a command or a file write, that is expected; wait for the
   user's decision.
5. Tick the issue's acceptance criteria as you satisfy them; if an issue
   turns out wrong or too big, stop and tell the user instead of quietly
   re-scoping.

## Hard rule — never commit, never push

The TDD phase **never** runs `git commit` and **never** runs `git push`.
It ends on implemented, tested code sitting in the working tree. Shipping
is a separate phase with its own explicit acceptance.

## Ending the phase

When ALL issues are implemented and their tests pass, propose Ship **once**
for the whole set — lint, type-check, commit, push, close the issues. The
proposal message carries **no marker**: the phase stays TDD until the user
explicitly accepts.

- If the user says "not yet" or asks for fixes — do the fixes, re-test,
  propose again (still no marker).
- On the user's explicit acceptance, end that acceptance reply with exactly
  one marker line as its last line and continue in the `brainstorm-ship`
  skill:

```
<!-- klepai:brainstorm phase="ship" -->
```

A side question mid-phase gets a normal answer with no marker — the phase
stays TDD and the work resumes when the user says to go on.
