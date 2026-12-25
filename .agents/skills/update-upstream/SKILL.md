---
name: update-upstream
description: Move eixo's provider layer (vendor/t3code, called upstream) to a newer version and repair the bridge where it broke. Use it when working on eixo and the user wants to update upstream, T3 Code, the vendored layer or the drivers, asks what is new there, or `scripts/upstream.sh update` failed.
---

# Update the provider layer

`vendor/t3code` is a checkout of the commit in `vendor/UPSTREAM`. It is never edited, and `vendor/UPSTREAM` is the only
file of it in our repo. All of our code that touches it is in `bridge/src/`, mainly in `bridge.ts` and `hostLayer.ts`.

## 1. In a worktree

A running eixo restarts its daemon as soon as a file in `bridge/src/` changes, so do not repair the bridge in the folder
it runs from:

```bash
git worktree add ../eixo-upstream -b upstream && cd ../eixo-upstream
scripts/upstream.sh status     # pinned, installed and newest version
scripts/upstream.sh update     # or: update <branch, tag or full commit>
```

`update` prints what changed in the files that we use, and a link to all of it. If the type check and the tests of the
bridge still pass, it writes the new commit into `vendor/UPSTREAM`: go on with step 4. If not, it goes back to the
old version, and the errors are above.

## 2. Stay on the new version to repair it

```bash
sed -i.bak "s/^COMMIT=.*/COMMIT=<full new commit>/" vendor/UPSTREAM && rm vendor/UPSTREAM.bak
scripts/upstream.sh setup --dev
cd bridge && npm run typecheck
```

One change upstream often makes dozens of errors. Start with the modules that are not found (TS2307) and the exports that
are gone (TS2305, TS2724): most of the "implicitly any" ones go away with them. For each, find out what happened to it:

- **A module or an export is gone.** Search for the name in `vendor/t3code/packages` and `vendor/t3code/apps/server/src`.
  Often it only moved, or a package now has one entry per file (`exports` in its `package.json`). If it is really gone, see
  what upstream uses in its place, and use that. Only if there is nothing, write the few lines that we need ourselves.
- **A type changed.** Read the function that we call, not only its type: the behavior may have changed with it.
- **A package is not found while the program runs.** `bridge/node_modules` has links only to what the bridge imports. Add
  one in `link` of `scripts/upstream.sh`, and run `setup --dev` again after deleting `vendor/t3code/node_modules/.eixo-setup`.
- **An error in a file of upstream itself** comes from what we import along with it. Do not edit the file: import something
  narrower, or change `bridge/tsconfig.json`.

## 3. What the type check does not see

Read the diff of these. The commits are not there locally, so get the old one first:

```bash
cd vendor/t3code && git fetch -q --depth 1 --filter=blob:none origin <old commit>
git diff <old commit> HEAD -- <file>
```

- **The adapters** (`apps/server/src/orchestration-v2/Adapters/`, `packages/provider-*/src/server/`). We wrap how they start
  Claude and Codex (`claudePermissions.ts`, `harnessConfig.ts`), and `tuiInstructionHooks.ts` changes the source of some
  while it is loaded. The tests of the bridge fail if the text it looks for is gone; then look for what took its place.
- **Prompts and instructions** (`runtimeInstructions.ts`, `orchestrationInstructions.ts`, `CodexDeveloperInstructions.ts`). We
  replace or strip them. New text of upstream must not reach the harness and speak of tools that we do not have.
- **Something that we do ourselves** and upstream does now as well. Prefer theirs and delete ours (see "Native first"
  in `AGENTS.md`).

## 4. Check it

```bash
cd bridge && npm run typecheck && node --test test/*.test.ts
cargo build --release
node scripts/e2e.mjs --list
```

The live checks call models and cost quota. Choose with `--harness` and `--only`: for each harness whose adapter changed at
least a prompt, a tool, an approval, a resume and the context checks. Run the whole suite only if the user says so.

## 5. Finish

Commit `vendor/UPSTREAM` together with the repairs. Say in the message from which commit to which, and what had to change.
Tell the user what is new for them, and what you did not check. Bring it into the main folder only when all of it works,
as the running eixo takes it over at once. Then run `scripts/upstream.sh setup` there, and remove the worktree.
