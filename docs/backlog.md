# Backlog

Known gaps that were left on purpose.

- **Recover from a context overflow.** If a harness reports that the context is full, eixo shows the error. Upstream's
  server goes on in a new session that starts from the history. `handoff.ts` already has what that needs.
- **More options of models.** The picker has effort and speed. Upstream also describes Claude's context window (200k or
  1M) and thinking switch, and the cheaper `flex` tier of Codex (`bridge/src/modelResolver.ts`).
- **A test for the size of what we add to a context.** The live check `context_hygiene` looks for text that should not be
  there. A unit test could also hold our tool descriptions and notes under a limit in bytes.
- **Rules of a project, and a check for rule files:** see [rules.md](rules.md).
- **Light terminals.** The `terminal` theme does not know whether the background is light, so white icons such as Codex's are
  hard to see there. Until eixo asks the terminal for its background (OSC 11), use a theme file with `"light": true`.
- **Keys for the media viewer.** Play and turning pages need the mouse.
