import assert from "node:assert/strict";
import * as NodeFS from "node:fs";
import * as NodeOS from "node:os";
import * as NodePath from "node:path";
import { test } from "node:test";

import { askInPlan, surfaceSafetyPrompts } from "../src/claudePermissions.ts";
import { hookOutput, installAntigravityHook, withCursorHook } from "../src/permissionHook.ts";
import {
  type PermissionMode,
  agyAction,
  cursorAction,
  decideAction,
  decideRequest,
  harnessPolicy,
  isClearlyReadOnlyCommand,
  isInside,
  ownToolAskedFor,
  permissionModeOf,
  surfacedRemovalReason,
} from "../src/permissionPolicy.ts";

const pair = (runtimeMode: any, interactionMode: any = "default") => ({ runtimeMode, interactionMode });
const MODES: Array<PermissionMode> = ["plan", "ask", "edits", "auto", "bypass"];

test("the global bypass lifts every mode but Plan", () => {
  assert.equal(permissionModeOf(pair("approval-required")), "ask");
  assert.equal(permissionModeOf(pair("approval-required"), true), "bypass");
  assert.equal(permissionModeOf(pair("full-access", "plan"), true), "plan");
});

test("Plan never keeps the power of the mode behind it", () => {
  for (const driver of ["claudeAgent", "codex", "antigravity", "cursor"]) {
    for (const bypassAll of [false, true]) {
      const policy = harnessPolicy(driver, pair("full-access", "plan"), bypassAll);
      assert.equal(policy.runtimeMode, "approval-required", driver);
      assert.equal(policy.interactionMode, "plan", driver);
    }
  }
  for (const bypassAll of [false, true]) {
    const piPlan = harnessPolicy("pi", pair("full-access", "plan"), bypassAll);
    assert.equal(piPlan.runtimeMode, "approval-required", "pi");
    assert.equal(piPlan.interactionMode, "default", "pi has no native plan mode; eixo refuses edits");
  }
  // Claude loses its plan tools with a read-only sandbox, so it must not get one.
  assert.equal(harnessPolicy("claudeAgent", pair("full-access", "plan")).sandboxPolicy, undefined);
});

test("Codex gets its bypass spelled out, or upstream would accept dangerous commands unseen", () => {
  const bypass = harnessPolicy("codex", pair("full-access"));
  assert.deepEqual(bypass.sandboxPolicy, { type: "dangerFullAccess" });
  assert.ok(bypass.approvalPolicy);
  // For Claude an explicit policy would mean another mode.
  assert.equal(harnessPolicy("claudeAgent", pair("full-access")).approvalPolicy, undefined);
  assert.equal(harnessPolicy("codex", pair("approval-required")).approvalPolicy, undefined);
});

test("Cursor's own reviewer only runs in Auto, because it refuses instead of asking", () => {
  for (const mode of ["approval-required", "auto-accept-edits", "full-access"]) {
    assert.equal(harnessPolicy("cursor", pair(mode)).approvalPolicy, "never", mode);
  }
  assert.equal(harnessPolicy("cursor", pair("auto")).approvalPolicy, undefined);
});

test("what each mode does with a request", () => {
  const decide = (request: Parameters<typeof decideRequest>[0], options = {}) =>
    MODES.map((mode) => decideRequest(request, mode, options)).join(" ");
  assert.equal(decide({ kind: "command" }), "ask ask ask ask accept");
  assert.equal(decide({ kind: "file-change" }), "decline ask ask ask accept");
  assert.equal(decide({ kind: "user_input" }), "ask ask ask ask ask");
  assert.equal(decide({ kind: "command", safetyCheck: true }), "ask ask ask ask ask");
  assert.equal(decide({ kind: "command", safetyCheck: true }, { safetyPrompts: "deny" }), "ask ask ask ask decline");
  const grants = new Set(["command"] as const);
  assert.equal(decide({ kind: "command", grant: "command" }, { grants }), "ask accept accept accept accept");
  assert.equal(decide({ kind: "command", grant: "command", safetyCheck: true }, { grants }), "ask ask ask ask ask");
});

test("a file is inside the project only after following links", (t) => {
  const root = NodeFS.mkdtempSync(NodePath.join(NodeOS.tmpdir(), "eixo-inside-"));
  t.after(() => NodeFS.rmSync(root, { recursive: true, force: true }));
  const project = NodePath.join(root, "project");
  NodeFS.mkdirSync(NodePath.join(project, "src"), { recursive: true });
  NodeFS.mkdirSync(NodePath.join(root, "project-other"));
  NodeFS.symlinkSync(root, NodePath.join(project, "out"));
  NodeFS.symlinkSync(NodePath.join(root, "nowhere"), NodePath.join(project, "dangling"));
  for (const path of ["a.txt", "src/new/deep.txt", `${project}/src/a`, "src/../b"]) assert.ok(isInside(path, project), path);
  for (const path of ["../a.txt", "out/a.txt", `${root}/project-other/a`, "/etc/passwd", "dangling"]) {
    assert.ok(!isInside(path, project), path);
  }
});

test("a path that the harness may expand is not taken for one in the project", (t) => {
  const root = NodeFS.realpathSync(NodeFS.mkdtempSync(NodePath.join(NodeOS.tmpdir(), "eixo-inside-")));
  t.after(() => NodeFS.rmSync(root, { recursive: true, force: true }));
  for (const path of ["~/.bashrc", "~", "file:///etc/passwd"]) {
    assert.equal(isInside(path, root), false, path);
    const edit = cursorAction({ tool: "Write", input: { file_path: path } });
    assert.equal(edit && decideAction(edit, "edits", { cwd: root }), "ask", path);
  }
  assert.equal(isInside("src/a~b.ts", root), true);
});

test("Cursor's tools: reading passes, the rest asks, and unknown tools ask too", () => {
  const act = (tool: string, input = {}) => cursorAction({ tool, input });
  assert.equal(act("Read", { file_path: "a" }), null);
  assert.equal(act("Task"), null);
  assert.equal(act("Shell", { command: "git status" }), null);
  assert.equal(act("Shell", { command: "touch a" })?.kind, "command");
  assert.deepEqual(act("Write", { file_path: "/p/a" })?.paths, ["/p/a"]);
  assert.equal(act("MCP:deploy", { env: "prod" })?.grant, "tool:deploy");
  assert.equal(act("SomethingNew")?.kind, "permission");
  const edit = (path: string) => decideAction(act("Write", { file_path: path })!, "edits", { cwd: "/tmp" });
  assert.equal(edit("/tmp/x.txt"), "accept");
  assert.equal(edit("/etc/x"), "ask");
  assert.equal(decideAction(act("Write", { file_path: "/tmp/x" })!, "plan", { cwd: "/tmp" }), "decline");
  // No path, no telling where it goes.
  assert.equal(decideAction(act("Write")!, "edits", { cwd: "/tmp" }), "ask");
});

test("Edits asks before a file that git, a shell or an agent runs by itself", (t) => {
  const cwd = NodeFS.mkdtempSync(NodePath.join(NodeOS.tmpdir(), "eixo-protected-"));
  t.after(() => NodeFS.rmSync(cwd, { recursive: true, force: true }));
  NodeFS.mkdirSync(NodePath.join(cwd, ".git"));
  NodeFS.symlinkSync(".git", NodePath.join(cwd, "innocent"));
  const edit = (path: string) =>
    decideAction({ kind: "file-change", grant: "file-change", prompt: "", paths: [path] }, "edits", { cwd });
  for (const path of [
    ".git/config", ".git/hooks/pre-commit", ".GIT/config", "innocent/config", "sub/.git/config", ".claude/settings.json",
    ".cursor/hooks.json", ".mcp.json", ".vscode/tasks.json", ".bashrc", `${cwd}/.envrc`,
    ".config/foo", "opencode.json", "opencode.jsonc",
  ]) {
    assert.equal(edit(path), "ask", path);
  }
  for (const path of [".gitignore", ".github/workflows/ci.yml", "src/git/config", ".env"]) assert.equal(edit(path), "accept", path);

  // eixo's own config/data folders are protected regardless of cwd.
  const prevCfg = process.env.EIXO_CONFIG_DIR;
  const prevData = process.env.EIXO_DATA_DIR;
  const customCfg = NodePath.join(cwd, "my-eixo-cfg");
  const customData = NodePath.join(cwd, "my-eixo-data");
  NodeFS.mkdirSync(customCfg, { recursive: true });
  NodeFS.mkdirSync(customData, { recursive: true });
  process.env.EIXO_CONFIG_DIR = customCfg;
  process.env.EIXO_DATA_DIR = customData;
  t.after(() => {
    if (prevCfg === undefined) delete process.env.EIXO_CONFIG_DIR;
    else process.env.EIXO_CONFIG_DIR = prevCfg;
    if (prevData === undefined) delete process.env.EIXO_DATA_DIR;
    else process.env.EIXO_DATA_DIR = prevData;
  });
  assert.equal(
    decideAction({ kind: "file-change", grant: "file-change", prompt: "", paths: ["settings.json"] }, "edits", { cwd: customCfg }),
    "ask",
  );
  assert.equal(
    decideAction({ kind: "file-change", grant: "file-change", prompt: "", paths: ["state.json"] }, "edits", { cwd: customData }),
    "ask",
  );
  const macEixo = NodePath.join(NodeOS.homedir(), "Library", "Application Support", "eixo");
  assert.equal(
    decideAction({ kind: "file-change", grant: "file-change", prompt: "", paths: [NodePath.join(macEixo, "settings.json")] }, "edits", {
      cwd: NodeOS.homedir(),
    }),
    "ask",
  );
});

test("isInside rejects empty base or dangling symlink root", (t) => {
  const dir = NodeFS.mkdtempSync(NodePath.join(NodeOS.tmpdir(), "eixo-inside-dangling-"));
  t.after(() => NodeFS.rmSync(dir, { recursive: true, force: true }));
  const brokenRoot = NodePath.join(dir, "broken-root");
  NodeFS.symlinkSync(NodePath.join(dir, "nonexistent"), brokenRoot);
  assert.equal(isInside("a.txt", ""), false);
  assert.equal(isInside("a.txt", brokenRoot), false);
  assert.equal(isInside(brokenRoot, brokenRoot), false);
});

test("agyAction ignores code/content keys and extracts only real path keys", () => {
  const edit = agyAction({
    tool: "edit_file",
    input: {
      Path: "/repo/src/app.ts",
      Target: "const x = '/etc/passwd';",
      Replacement: "const x = '/tmp/ok';",
    },
  });
  assert.deepEqual(edit?.paths, ["/repo/src/app.ts"]);

  const replace = agyAction({
    tool: "replace_file_content",
    input: {
      TargetFile: "/repo/src/index.ts",
      TargetContent: "import foo from '../outside';",
      ReplacementContent: "import foo from './inside';",
      FileText: "raw text",
      SourceCode: "code",
      TargetSnippet: "snippet",
      FileBody: "body",
      FileDiff: "diff",
      OldTarget: "old",
      NewContent: "new",
    },
  });
  assert.deepEqual(replace?.paths, ["/repo/src/index.ts"]);

  const move = agyAction({
    tool: "move_file",
    input: {
      SourcePath: "/repo/a.ts",
      DestinationPath: "/repo/b.ts",
      TargetDir: "/repo/out",
      Directory: "/repo",
    },
  });
  assert.deepEqual(move?.paths, ["/repo/a.ts", "/repo/b.ts", "/repo/out", "/repo"]);
});

test("agy's tools: only file changes are ours to check", () => {
  assert.deepEqual(agyAction({ tool: "write_file", input: { Path: "/p/a", Content: "x" } })?.paths, ["/p/a"]);
  for (const tool of ["replace_file_content", "delete_directory", "move", "edit_notebook", "multi_edit"]) {
    assert.equal(agyAction({ tool, input: {} })?.kind, "file-change", tool);
  }
  for (const tool of ["read_file", "view_file", "run_command", "grep_search", "browser_move_mouse", "read_notebook"]) {
    assert.equal(agyAction({ tool, input: {} }), null, tool);
  }
});

test("only plain commands that cannot change anything count as reading", () => {
  for (const command of ["ls", "ls -la src", "git status", "git diff --stat HEAD~2", "rg foo src", "cat a.txt", "git log --oneline"]) {
    assert.ok(isClearlyReadOnlyCommand(command), command);
  }
  for (const command of [
    "", "ls; rm a", "ls\nrm a", "cat a > b", "echo $(rm a)", "ls | xargs rm", "touch a", "git push", "git checkout .",
    "git log --output=x", "git log --outp=x", "git diff --ext-diff", "rg --pre sh foo", "rg -z foo", "rg -iz foo", "rg -nz foo",
    "FOO=1 ls", "find . -delete",
    "git -c core.pager=x log", "ls & rm a", "./ls", "sudo ls",
  ]) {
    assert.ok(!isClearlyReadOnlyCommand(command), command);
  }
});

test("a removal that Claude flags reaches the user in words upstream does not decline", async () => {
  assert.match(surfacedRemovalReason("Dangerous rm operation on critical path: /x")!, /^Removal safety check: Dangerous rm/);
  assert.doesNotMatch(surfacedRemovalReason("a dangerous removal of /x")!, /dangerous removal/i);
  assert.equal(surfacedRemovalReason("Write outside the project"), null);
  let seen: any;
  const wrapped = surfaceSafetyPrompts(async (_tool, input, options) => {
    seen = options;
    return { behavior: "allow", updatedInput: input };
  });
  const base = { signal: new AbortController().signal, toolUseID: "t" } as any;
  await wrapped("Bash", {}, { ...base, decisionReason: "\u001b[31mDangerous rm\u001b[0m on /", suggestions: [{ type: "setMode" }, { type: "addRules" }] });
  assert.equal(seen.suppressAlwaysAllowRule, true);
  assert.deepEqual(seen.suggestions, [{ type: "addRules" }]);
  await wrapped("Bash", {}, { ...base, decisionReason: "npm test" });
  assert.equal(seen.decisionReason, "npm test");
  assert.equal(seen.suppressAlwaysAllowRule, undefined);
});

test("our own MCP tools are told from others by the exact question", () => {
  assert.equal(ownToolAskedFor("command", { prompt: "Run mcp_t3-code_show_media" }), "show_media");
  assert.equal(ownToolAskedFor("command", { prompt: "Run mcp_t3-code_show_media" }, "antigravity"), "show_media");
  assert.equal(ownToolAskedFor("command", { prompt: "Run mcp_t3-code_show_media" }, "claudeAgent"), null);
  assert.equal(ownToolAskedFor("command", { prompt: "Run mcp_t3-code_show_media" }, "codex"), null);
  assert.equal(ownToolAskedFor("command", { prompt: "Run mcp_t3-code_show_media; rm -rf x" }), null);
  const prompt = 'Allow the t3-code MCP server to run tool "show_media"?';
  assert.equal(ownToolAskedFor("mcp-elicitation", { prompt, appName: "t3-code" }), "show_media");
  assert.equal(ownToolAskedFor("mcp-elicitation", { prompt, appName: "other" }), null);
});

test("the Cursor hook goes in front of the user's hooks and keeps them", () => {
  const user = { version: 1, hooks: { stop: [{ command: "a" }], preToolUse: [{ command: "b" }] } };
  const merged = JSON.parse(withCursorHook(JSON.stringify(user), "ours"));
  assert.deepEqual(merged.hooks.stop, user.hooks.stop);
  assert.deepEqual(merged.hooks.preToolUse.map((h: any) => h.command), ["ours", "b"]);
  assert.equal(merged.hooks.preToolUse[0].failClosed, true);
  assert.equal(merged.hooks.preToolUse[0].matcher, "^(?!MCP:)");
  assert.deepEqual(merged.hooks.beforeMCPExecution.map((h: any) => h.command), ["ours"]);
  assert.equal(merged.hooks.beforeMCPExecution[0].failClosed, true);
  for (const broken of [null, "", "not json", "[]"]) {
    assert.equal(JSON.parse(withCursorHook(broken, "ours")).hooks.preToolUse.length, 1);
  }
});

test("the hook answers each harness in its own words", (t) => {
  assert.deepEqual(hookOutput("cursor", { verdict: "allow" }), { permission: "allow" });
  assert.equal((hookOutput("cursor", { verdict: "ask" }) as any).permission, "deny");
  assert.deepEqual(hookOutput("antigravity", { verdict: "allow" }), {});
  assert.equal((hookOutput("antigravity", { verdict: "ask" }) as any).decision, "force_ask");
  assert.equal((hookOutput("antigravity", { verdict: "deny" }) as any).decision, "deny");
  const profile = NodeFS.mkdtempSync(NodePath.join(NodeOS.tmpdir(), "eixo-agy-"));
  t.after(() => NodeFS.rmSync(profile, { recursive: true, force: true }));
  installAntigravityHook(profile, "/run/it's.sock");
  installAntigravityHook(profile, "/run/it's.sock");
  const file = NodePath.join(profile, "config/plugins/eixo-permissions/hooks.json");
  const hook = JSON.parse(NodeFS.readFileSync(file, "utf8"))["eixo-permissions"].PreToolUse[0].hooks[0];
  assert.match(hook.command, /'antigravity' '\/run\/it'\\''s\.sock'$/);
});

test("Claude's own reviewer stays out of Plan, whatever form the settings have", (t) => {
  const dir = NodeFS.mkdtempSync(NodePath.join(NodeOS.tmpdir(), "eixo-settings-"));
  t.after(() => NodeFS.rmSync(dir, { recursive: true }));
  const file = NodePath.join(dir, "settings.json");
  NodeFS.writeFileSync(file, '{"model":"a"}');
  const off = { useAutoModeDuringPlan: false };
  assert.deepEqual(askInPlan(undefined), off);
  assert.deepEqual(askInPlan({ model: "a", useAutoModeDuringPlan: true }), { model: "a", ...off });
  assert.deepEqual(askInPlan('{"model":"a"}'), { model: "a", ...off });
  assert.deepEqual(askInPlan(file), { model: "a", ...off });
});
