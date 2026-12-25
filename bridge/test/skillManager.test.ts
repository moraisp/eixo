import assert from "node:assert/strict";
import * as NodeFS from "node:fs";
import * as NodeOS from "node:os";
import * as NodePath from "node:path";
import test from "node:test";

import {
  checkManagedSkillUpdates,
  autoDedupDuplicateSkills,
  dedupAllManagedSkills,
  dedupManagedSkill,
  deleteManagedSkill,
  discoverManagedSkills,
  parseSkillFrontmatterRich,
} from "../src/skillManager.ts";
import { SkillUsageCache } from "../src/skillUsage.ts";

function makeTempEnv() {
  const root = NodeFS.mkdtempSync(NodePath.join(NodeOS.tmpdir(), "eixo-skill-mgr-"));
  const home = NodePath.join(root, "home");
  const cwd = NodePath.join(root, "project");
  const cacheDir = NodePath.join(root, "cache");
  const dataDir = NodePath.join(root, "data");
  NodeFS.mkdirSync(home, { recursive: true });
  NodeFS.mkdirSync(cwd, { recursive: true });
  return { root, home, cwd, cacheDir, dataDir, cleanup: () => NodeFS.rmSync(root, { recursive: true, force: true }) };
}

function writeSkill(baseDir: string, name: string, frontmatterExtra = "", body = "# Skill body\n") {
  const dir = NodePath.join(baseDir, name);
  NodeFS.mkdirSync(dir, { recursive: true });
  const md = `---\nname: ${name}\ndescription: Test skill ${name}\n${frontmatterExtra}---\n\n${body}`;
  NodeFS.writeFileSync(NodePath.join(dir, "SKILL.md"), md, "utf8");
  return dir;
}

test("parseSkillFrontmatterRich parses folded descriptions, nested metadata version and source", () => {
  const raw = `---
name: my-skill
description: >
  Line one of description
  and line two.
metadata:
  version: "1.4.2"
  repository: https://github.com/acme/agent-skills
---
# Body`;
  const parsed = parseSkillFrontmatterRich(raw, "fallback");
  assert.equal(parsed.name, "my-skill");
  assert.equal(parsed.description, "Line one of description and line two.");
  assert.equal(parsed.version, "1.4.2");
  assert.equal(parsed.source, "https://github.com/acme/agent-skills");
});

test("discoverManagedSkills classifies origins, scopes, duplicates, lockfiles, git repos, plugins, and external targets", () => {
  const env = makeTempEnv();
  try {
    const agentsDir = NodePath.join(env.home, ".agents", "skills");
    const claudeDir = NodePath.join(env.home, ".claude", "skills");
    const codexDir = NodePath.join(env.home, ".codex", "skills");
    const projClaudeDir = NodePath.join(env.cwd, ".claude", "skills");
    NodeFS.mkdirSync(agentsDir, { recursive: true });
    NodeFS.mkdirSync(claudeDir, { recursive: true });
    NodeFS.mkdirSync(codexDir, { recursive: true });
    NodeFS.mkdirSync(projClaudeDir, { recursive: true });

    // 1. Canonical skill in ~/.agents/skills symlinked into ~/.claude/skills + tracked in .skill-lock.json
    const canonDir = writeSkill(agentsDir, "obsidian-notes");
    NodeFS.symlinkSync(canonDir, NodePath.join(claudeDir, "obsidian-notes"), "dir");
    NodeFS.writeFileSync(
      NodePath.join(env.home, ".agents", ".skill-lock.json"),
      JSON.stringify({
        version: 3,
        skills: {
          "obsidian-notes": {
            source: "kepano/obsidian-skills",
            skillFolderHash: "abcdef1234567890",
          },
        },
      }),
      "utf8",
    );

    // 2. Codex-only skill (candidate to move -> .agents) with frontmatter repo
    writeSkill(codexDir, "godot-master", "source: https://github.com/thedivergentai/gd-agentic-skills\n");

    // 3. Duplicate real copies in BOTH ~/.agents/skills and ~/.codex/skills
    writeSkill(agentsDir, "dup-skill", "", "Canonical version\n");
    writeSkill(codexDir, "dup-skill", "", "Old duplicate copy\n");

    // 4. Local project skill in <cwd>/.claude/skills
    writeSkill(projClaudeDir, "local-helper");

    // 5. External app-owned skill symlinked into ~/.agents/skills (must NEVER delete external dir)
    const extDir = writeSkill(NodePath.join(env.home, ".local", "lib", "hypr-computer", "skills"), "hypr-computer");
    NodeFS.symlinkSync(extDir, NodePath.join(agentsDir, "hypr-computer"), "dir");

    // 6. Git-backed skill
    const gitSkillDir = writeSkill(agentsDir, "git-skill");
    const dotGit = NodePath.join(gitSkillDir, ".git");
    NodeFS.mkdirSync(NodePath.join(dotGit, "refs", "heads"), { recursive: true });
    NodeFS.writeFileSync(NodePath.join(dotGit, "HEAD"), "ref: refs/heads/main\n");
    NodeFS.writeFileSync(NodePath.join(dotGit, "refs", "heads", "main"), "1234567890abcdef1234567890abcdef12345678\n");
    NodeFS.writeFileSync(
      NodePath.join(dotGit, "config"),
      '[remote "origin"]\n\turl = https://github.com/example/git-skill.git\n',
    );

    // 7. Claude plugin skill
    const plugPath = NodePath.join(env.home, ".claude", "plugins", "cache", "openai-codex", "codex", "1.0.6");
    writeSkill(NodePath.join(plugPath, "skills"), "codex-cli-runtime");
    NodeFS.mkdirSync(NodePath.join(env.home, ".claude", "plugins"), { recursive: true });
    NodeFS.writeFileSync(
      NodePath.join(env.home, ".claude", "plugins", "installed_plugins.json"),
      JSON.stringify({
        version: 2,
        plugins: {
          "codex@openai-codex": [{ installPath: plugPath, version: "1.0.6", gitCommitSha: "db52e28fff" }],
        },
      }),
    );
    NodeFS.writeFileSync(
      NodePath.join(env.home, ".claude", "plugins", "known_marketplaces.json"),
      JSON.stringify({
        "openai-codex": { source: { source: "github", repo: "openai/codex-plugin-cc" } },
      }),
    );

    const found = discoverManagedSkills({ cwd: env.cwd, options: { homeDir: env.home } });
    const byName = new Map(found.map((s) => [s.name, s]));

    const obs = byName.get("obsidian-notes")!;
    assert.equal(obs.origin, "agents");
    assert.equal(obs.scope, "global");
    assert.equal(obs.canDedup, false);
    assert.deepEqual(obs.linkedHarnesses, ["agents", "claude"]);
    assert.equal(obs.updateKind, "skills-cli");
    assert.equal(obs.remoteSource, "kepano/obsidian-skills");
    assert.equal(obs.version, "abcdef1");

    const godot = byName.get("godot-master")!;
    assert.equal(godot.origin, "codex");
    assert.equal(godot.scope, "global");
    assert.equal(godot.canDedup, true);
    assert.equal(godot.dedupTarget, NodePath.join(agentsDir, "godot-master"));
    assert.equal(godot.updateKind, "skills-add");
    assert.equal(godot.remoteSource, "thedivergentai/gd-agentic-skills");

    const dup = byName.get("dup-skill")!;
    assert.equal(dup.duplicatePaths.length, 1);
    assert.equal(dup.canDedup, true);
    assert.match(dup.dedupReason ?? "", /merge 2 differing copies/);

    const loc = byName.get("local-helper")!;
    assert.equal(loc.scope, "local");
    assert.equal(loc.origin, "project:claude");
    assert.equal(loc.canDedup, true);
    assert.equal(loc.dedupTarget, NodePath.join(env.cwd, ".agents", "skills", "local-helper"));

    const ext = byName.get("hypr-computer")!;
    assert.equal(ext.isExternalTarget, true);
    assert.equal(ext.canDedup, false);
    assert.equal(ext.canDelete, true);
    assert.equal(ext.deletePlan.every((st) => st.op === "unlink"), true);

    const gsk = byName.get("git-skill")!;
    assert.equal(gsk.updateKind, "git");
    assert.equal(gsk.version, "1234567");
    assert.equal(gsk.remoteSource, "example/git-skill");

    const plug = byName.get("codex-cli-runtime")!;
    assert.equal(plug.origin, "claude-plugin");
    assert.equal(plug.updateKind, "claude-plugin");
    assert.equal(plug.version, "v1.0.6");
    assert.equal(plug.remoteSource, "openai/codex-plugin-cc");
    assert.equal(plug.pluginId, "codex@openai-codex");
  } finally {
    env.cleanup();
  }
});

test("dedupManagedSkill moves codex skill and merges duplicate copies into .agents while preserving symlinks", () => {
  const env = makeTempEnv();
  try {
    const agentsDir = NodePath.join(env.home, ".agents", "skills");
    const codexDir = NodePath.join(env.home, ".codex", "skills");
    const projClaudeDir = NodePath.join(env.cwd, ".claude", "skills");
    NodeFS.mkdirSync(agentsDir, { recursive: true });
    NodeFS.mkdirSync(codexDir, { recursive: true });
    NodeFS.mkdirSync(projClaudeDir, { recursive: true });

    // Case 1: Move codex-only skill -> ~/.agents/skills
    writeSkill(codexDir, "unslop", "", "Unique content\n");
    const res1 = dedupManagedSkill({ id: "global:unslop", cwd: env.cwd, options: { homeDir: env.home } });
    assert.equal(res1.ok, true);
    const movedPath = NodePath.join(agentsDir, "unslop");
    assert.equal(NodeFS.lstatSync(movedPath).isDirectory(), true);
    assert.equal(NodeFS.lstatSync(NodePath.join(codexDir, "unslop")).isSymbolicLink(), true);
    assert.equal(NodeFS.realpathSync(NodePath.join(codexDir, "unslop")), movedPath);

    // Re-discovering confirms it is now canonical and no longer needs dedup
    const after1 = discoverManagedSkills({ cwd: env.cwd, options: { homeDir: env.home } }).find((s) => s.name === "unslop")!;
    assert.equal(after1.origin, "agents");
    assert.equal(after1.canDedup, false);
    assert.deepEqual(after1.linkedHarnesses, ["agents", "codex"]);

    // Case 2: Merge duplicate real copies (keep .agents, replace codex copy with symlink)
    writeSkill(agentsDir, "dup", "", "Keep me\n");
    writeSkill(codexDir, "dup", "", "Duplicate copy\n");
    const res2 = dedupManagedSkill({ id: "global:dup", cwd: env.cwd, options: { homeDir: env.home } });
    assert.equal(res2.ok, true);
    assert.equal(NodeFS.lstatSync(NodePath.join(codexDir, "dup")).isSymbolicLink(), true);
    assert.ok(NodeFS.readFileSync(NodePath.join(agentsDir, "dup", "SKILL.md"), "utf8").includes("Keep me"));

    // Case 3: Local skill dedups to <cwd>/.agents/skills by default, or ~/.agents/skills when targetScope="global"
    writeSkill(projClaudeDir, "proj-only");
    const res3 = dedupManagedSkill({ id: "local:proj-only", cwd: env.cwd, options: { homeDir: env.home } });
    assert.equal(res3.ok, true);
    const projAgentsTarget = NodePath.join(env.cwd, ".agents", "skills", "proj-only");
    assert.equal(NodeFS.lstatSync(projAgentsTarget).isDirectory(), true);
    assert.equal(NodeFS.lstatSync(NodePath.join(projClaudeDir, "proj-only")).isSymbolicLink(), true);
  } finally {
    env.cleanup();
  }
});

test("deleteManagedSkill removes user skill + symlinks + lock entry, and never deletes external app target", async () => {
  const env = makeTempEnv();
  try {
    const agentsDir = NodePath.join(env.home, ".agents", "skills");
    const claudeDir = NodePath.join(env.home, ".claude", "skills");
    NodeFS.mkdirSync(agentsDir, { recursive: true });
    NodeFS.mkdirSync(claudeDir, { recursive: true });

    // User skill + symlink + lockfile entry
    const userDir = writeSkill(agentsDir, "caveman");
    NodeFS.symlinkSync(userDir, NodePath.join(claudeDir, "caveman"), "dir");
    const lockPath = NodePath.join(env.home, ".agents", ".skill-lock.json");
    NodeFS.writeFileSync(lockPath, JSON.stringify({ version: 3, skills: { caveman: { source: "x/y" }, keep: { source: "a/b" } } }));

    const del1 = await deleteManagedSkill({ id: "global:caveman", cwd: env.cwd, options: { homeDir: env.home } });
    assert.equal(del1.ok, true);
    assert.equal(NodeFS.existsSync(userDir), false);
    assert.equal(NodeFS.existsSync(NodePath.join(claudeDir, "caveman")), false);
    const lockAfter = JSON.parse(NodeFS.readFileSync(lockPath, "utf8")) as { skills: Record<string, unknown> };
    assert.equal("caveman" in lockAfter.skills, false);
    assert.equal("keep" in lockAfter.skills, true);

    // External app skill symlink -> must unlink symlink ONLY, keeping app folder untouched
    const extTarget = writeSkill(NodePath.join(env.home, ".local", "lib", "my-app", "skills"), "ext-skill");
    const extLink = NodePath.join(agentsDir, "ext-skill");
    NodeFS.symlinkSync(extTarget, extLink, "dir");

    const del2 = await deleteManagedSkill({ id: "global:ext-skill", cwd: env.cwd, options: { homeDir: env.home } });
    assert.equal(del2.ok, true);
    assert.equal(NodeFS.existsSync(extLink), false);
    assert.equal(NodeFS.existsSync(NodePath.join(extTarget, "SKILL.md")), true);
  } finally {
    env.cleanup();
  }
});

test("SkillUsageCache performs 100% local incremental scans, skips unchanged files, and tails appended bytes only", async () => {
  const env = makeTempEnv();
  try {
    const codexLogs = NodePath.join(env.root, "logs", "codex");
    const claudeLogs = NodePath.join(env.root, "logs", "claude");
    const agyBrain = NodePath.join(env.root, "logs", "agy", "conv-1", ".system_generated", "logs");
    NodeFS.mkdirSync(codexLogs, { recursive: true });
    NodeFS.mkdirSync(claudeLogs, { recursive: true });
    NodeFS.mkdirSync(agyBrain, { recursive: true });

    const codexFile = NodePath.join(codexLogs, "rollout-1.jsonl");
    NodeFS.writeFileSync(
      codexFile,
      [
        // Developer system prompt must be ignored (no false positive!)
        JSON.stringify({
          timestamp: "2026-12-20T10:00:00Z",
          payload: { type: "message", role: "developer", content: [{ text: "/home/u/.agents/skills/never-used/SKILL.md" }] },
        }),
        // Real Codex <skill> tag invocation
        JSON.stringify({
          timestamp: "2026-12-20T10:05:00Z",
          payload: { type: "message", role: "user", content: [{ text: "<skill>\n<name>ponytail</name>\n</skill>" }] },
        }),
        // Real Codex tool reading SKILL.md
        JSON.stringify({
          timestamp: "2026-12-21T12:00:00Z",
          payload: { type: "custom_tool_call", input: 'cat /home/u/.codex/skills/unslop/SKILL.md' },
        }),
      ].join("\n") + "\n",
    );

    const claudeFile = NodePath.join(claudeLogs, "sess-1.jsonl");
    NodeFS.writeFileSync(
      claudeFile,
      JSON.stringify({
        timestamp: "2026-12-22T09:00:00Z",
        message: {
          content: [{ type: "tool_use", name: "Skill", input: { skill: "ponytail" } }],
        },
      }) + "\n",
    );

    const agyFile = NodePath.join(agyBrain, "transcript.jsonl");
    NodeFS.writeFileSync(
      agyFile,
      JSON.stringify({
        created_at: "2026-12-23T08:00:00Z",
        tool_calls: [{ name: "read_file", args: { Path: '"/home/u/.agents/skills/obsidian-notes/SKILL.md"' } }],
      }) + "\n",
    );

    const logRoots = [
      { harness: "codex" as const, dir: codexLogs, mode: "jsonl-recursive" as const },
      { harness: "claude" as const, dir: claudeLogs, mode: "jsonl-recursive" as const },
      { harness: "agy-cli" as const, dir: NodePath.join(env.root, "logs", "agy"), mode: "agy-brain" as const },
    ];

    const cache1 = new SkillUsageCache({ homeDir: env.home, cacheDir: env.cacheDir, logRoots });
    assert.equal(cache1.hasWarmCache(), false);

    // 1) Initial cold scan
    const m1 = await cache1.refreshIncremental();
    assert.equal(m1.scannedFiles, 3);
    assert.equal(m1.skippedFiles, 0);
    const t1 = cache1.getTotals();
    assert.equal(t1.get("never-used"), undefined);
    assert.equal(t1.get("ponytail")?.calls, 2);
    assert.equal(t1.get("ponytail")?.sessions, 2);
    assert.equal(t1.get("ponytail")?.lastUsed, "2026-12-22T09:00:00Z");
    assert.equal(t1.get("unslop")?.calls, 1);
    assert.equal(t1.get("obsidian-notes")?.calls, 1);

    // 2) Reload from disk — zero changes => 0 files scanned, 0 bytes read!
    const cache2 = new SkillUsageCache({ homeDir: env.home, cacheDir: env.cacheDir, logRoots });
    assert.equal(cache2.hasWarmCache(), true);
    const m2 = await cache2.refreshIncremental();
    assert.equal(m2.scannedFiles, 0);
    assert.equal(m2.skippedFiles, 3);
    assert.equal(m2.bytesRead, 0);

    // 3) Append 1 new line to claudeFile — ONLY the appended tail bytes are read!
    const appendedLine =
      JSON.stringify({
        timestamp: "2026-12-23T11:00:00Z",
        message: {
          content: [{ type: "tool_use", name: "Skill", input: { skill: "ponytail" } }],
        },
      }) + "\n";
    NodeFS.appendFileSync(claudeFile, appendedLine);

    const m3 = await cache2.refreshIncremental();
    assert.equal(m3.scannedFiles, 1);
    assert.equal(m3.skippedFiles, 2);
    assert.equal(m3.bytesRead, Buffer.byteLength(appendedLine, "utf8"));
    const t3 = cache2.getTotals();
    assert.equal(t3.get("ponytail")?.calls, 3);
    assert.equal(t3.get("ponytail")?.lastUsed, "2026-12-23T11:00:00Z");

    // 4) Live bump reflects immediately before log flush
    cache2.recordLiveUse("ponytail", "antigravity");
    assert.equal(cache2.getTotals().get("ponytail")?.calls, 4);

    // 5) Deleting a log file prunes it cleanly on next incremental refresh
    NodeFS.unlinkSync(agyFile);
    const m4 = await cache2.refreshIncremental();
    assert.equal(m4.cachedFiles, 2);
    assert.equal(cache2.getTotals().get("obsidian-notes"), undefined);
  } finally {
    env.cleanup();
  }
});

test("structural harness-internal detection scopes claude-synced, plugins, and frontmatter without hardcoding", () => {
  const env = makeTempEnv();
  try {
    const agentsDir = NodePath.join(env.home, ".agents", "skills");
    const claudeDir = NodePath.join(env.home, ".claude", "skills");
    const syncedDir = NodePath.join(env.home, ".claude", "skills", "synced", "bucket-1");
    const codexDir = NodePath.join(env.home, ".codex", "skills");
    NodeFS.mkdirSync(agentsDir, { recursive: true });
    NodeFS.mkdirSync(claudeDir, { recursive: true });
    NodeFS.mkdirSync(syncedDir, { recursive: true });
    NodeFS.mkdirSync(codexDir, { recursive: true });

    // Regular user skills — universal (harnessManaged = false, harnessScope = null)
    writeSkill(agentsDir, "shared-skill");
    writeSkill(codexDir, "loose-codex-skill");

    // Claude synced skill — structurally claude-only
    writeSkill(syncedDir, "docx");

    // Claude-only frontmatter (`context: fork`) inside ~/.claude/skills — structurally claude-only
    writeSkill(claudeDir, "forked-claude-helper", "context: fork\nallowed-tools: Read, Bash\n");

    // Explicit frontmatter `harness: codex`
    writeSkill(codexDir, "codex-declared", "harness: codex\n");

    const skills = discoverManagedSkills({
      cwd: env.cwd,
      activeHarness: "antigravity",
      providerSkills: [{ name: "agy-builtin", description: "Builtin" }],
      options: { homeDir: env.home },
    });
    const byName = new Map(skills.map((s) => [s.name, s]));

    assert.equal(byName.get("shared-skill")?.harnessManaged, false);
    assert.equal(byName.get("shared-skill")?.harnessScope, null);

    assert.equal(byName.get("loose-codex-skill")?.harnessManaged, false);
    assert.equal(byName.get("loose-codex-skill")?.harnessScope, null);
    assert.equal(byName.get("loose-codex-skill")?.canDedup, true);

    assert.equal(byName.get("docx")?.harnessManaged, true);
    assert.equal(byName.get("docx")?.harnessScope, "claude");
    assert.equal(byName.get("docx")?.canDedup, false);

    assert.equal(byName.get("forked-claude-helper")?.harnessManaged, true);
    assert.equal(byName.get("forked-claude-helper")?.harnessScope, "claude");
    assert.equal(byName.get("forked-claude-helper")?.canDedup, false);

    assert.equal(byName.get("codex-declared")?.harnessManaged, true);
    assert.equal(byName.get("codex-declared")?.harnessScope, "codex");
    assert.equal(byName.get("codex-declared")?.canDedup, false);

    assert.equal(byName.get("agy-builtin")?.harnessManaged, true);
    assert.equal(byName.get("agy-builtin")?.harnessScope, "antigravity");
  } finally {
    env.cleanup();
  }
});

test("autoDedupDuplicateSkills merges only true multi-copy duplicates while dedupAllManagedSkills consolidates all eligible user skills", () => {
  const env = makeTempEnv();
  try {
    const agentsDir = NodePath.join(env.home, ".agents", "skills");
    const codexDir = NodePath.join(env.home, ".codex", "skills");
    const syncedDir = NodePath.join(env.home, ".claude", "skills", "synced", "bucket-1");
    NodeFS.mkdirSync(agentsDir, { recursive: true });
    NodeFS.mkdirSync(codexDir, { recursive: true });
    NodeFS.mkdirSync(syncedDir, { recursive: true });

    // Two byte-identical copies
    writeSkill(agentsDir, "real-dup", "", "Same\n");
    writeSkill(codexDir, "real-dup", "", "Same\n");
    // Single-copy loose skill in ~/.codex/skills
    writeSkill(codexDir, "loose-skill", "", "Single copy\n");
    // Claude synced skill (must NEVER be moved/touched)
    writeSkill(syncedDir, "claude-pdf", "", "Synced\n");

    // 1) autoDedupDuplicateSkills merges ONLY real-dup, leaving loose-skill untouched
    const autoRes = autoDedupDuplicateSkills({ cwd: env.cwd, options: { homeDir: env.home } });
    assert.deepEqual(
      autoRes.deduped.map((d) => d.name),
      ["real-dup"],
    );
    assert.equal(NodeFS.lstatSync(NodePath.join(codexDir, "real-dup")).isSymbolicLink(), true);
    assert.equal(NodeFS.lstatSync(NodePath.join(codexDir, "loose-skill")).isDirectory(), true);

    // 2) dedupAllManagedSkills consolidates loose-skill -> ~/.agents/skills, leaving claude-pdf untouched
    const allRes = dedupAllManagedSkills({ cwd: env.cwd, options: { homeDir: env.home } });
    assert.equal(allRes.ok, true);
    assert.deepEqual(allRes.moved, ["loose-skill"]);
    assert.equal(NodeFS.lstatSync(NodePath.join(agentsDir, "loose-skill")).isDirectory(), true);
    assert.equal(NodeFS.lstatSync(NodePath.join(codexDir, "loose-skill")).isSymbolicLink(), true);
    assert.equal(NodeFS.existsSync(NodePath.join(agentsDir, "claude-pdf")), false);
  } finally {
    env.cleanup();
  }
});

test("discoverManagedSkills discovers project and global Cursor skills", () => {
  const env = makeTempEnv();
  try {
    const projectCursor = NodePath.join(env.cwd, ".cursor", "skills");
    const globalCursor = NodePath.join(env.home, ".cursor", "skills");
    const builtinCursor = NodePath.join(env.home, ".cursor", "skills-cursor");
    NodeFS.mkdirSync(projectCursor, { recursive: true });
    NodeFS.mkdirSync(globalCursor, { recursive: true });
    NodeFS.mkdirSync(builtinCursor, { recursive: true });

    writeSkill(projectCursor, "proj-cursor-skill", "description: Project cursor skill\n", "Body\n");
    writeSkill(globalCursor, "user-cursor-skill", "description: Global cursor skill\n", "Body\n");
    writeSkill(builtinCursor, "builtin-cursor-skill", "description: Builtin cursor skill\n", "Body\n");

    const found = discoverManagedSkills({ cwd: env.cwd, options: { homeDir: env.home } });
    const byName = new Map(found.map((s) => [s.name, s]));
    assert.equal(byName.get("proj-cursor-skill")?.origin, "project:cursor");
    assert.equal(byName.get("proj-cursor-skill")?.scope, "local");
    assert.equal(byName.get("user-cursor-skill")?.origin, "cursor");
    assert.equal(byName.get("user-cursor-skill")?.scope, "global");
    assert.equal(byName.get("builtin-cursor-skill")?.origin, "cursor-builtin");
    assert.equal(byName.get("builtin-cursor-skill")?.scope, "builtin");
    assert.equal(byName.get("builtin-cursor-skill")?.harnessScope, "cursor");
    assert.equal(byName.get("builtin-cursor-skill")?.harnessManaged, true);
    assert.equal(byName.get("builtin-cursor-skill")?.isExternalTarget, true);
    assert.equal(byName.get("builtin-cursor-skill")?.canDelete, false);
    assert.equal(byName.get("builtin-cursor-skill")?.deleteLabel, "Built-in");
    assert.equal(byName.get("builtin-cursor-skill")?.canDedup, false);
    assert.equal(byName.get("builtin-cursor-skill")?.version, "builtin");
  } finally {
    env.cleanup();
  }
});

/** Every regular file below `root`, so tests can assert that nothing was lost. */
function readTree(root: string): Record<string, string> {
  const out: Record<string, string> = {};
  for (const ent of NodeFS.readdirSync(root, { withFileTypes: true, recursive: true })) {
    if (!ent.isFile()) continue;
    const full = NodePath.join(ent.parentPath, ent.name);
    out[NodePath.relative(root, full)] = NodeFS.readFileSync(full, "utf8");
  }
  return out;
}

test("auto-dedup and dedup-all never touch copies whose contents differ", () => {
  const env = makeTempEnv();
  try {
    const agentsDir = NodePath.join(env.home, ".agents", "skills");
    const claudeDir = NodePath.join(env.home, ".claude", "skills");
    // Older canonical copy, newer edited copy with an extra script.
    writeSkill(agentsDir, "deploy", "", "old\n");
    const edited = writeSkill(claudeDir, "deploy", "", "edited\n");
    NodeFS.writeFileSync(NodePath.join(edited, "run.sh"), "echo hi\n");
    // Draft folder that still carries the original frontmatter name.
    writeSkill(agentsDir, "foo", "", "original\n");
    NodeFS.cpSync(NodePath.join(agentsDir, "foo"), NodePath.join(agentsDir, "foo-draft"), { recursive: true });
    NodeFS.appendFileSync(NodePath.join(agentsDir, "foo-draft", "SKILL.md"), "draft\n");

    const before = readTree(env.home);
    const options = { homeDir: env.home };
    assert.deepEqual(autoDedupDuplicateSkills({ cwd: env.cwd, options }).deduped, []);
    assert.deepEqual(readTree(env.home), before);

    const all = dedupAllManagedSkills({ cwd: env.cwd, options });
    assert.deepEqual(all.moved, []);
    assert.match(all.message, /deploy/);
    assert.deepEqual(readTree(env.home), before);
  } finally {
    env.cleanup();
  }
});

test("dedup is a no-op when .agents/skills is a symlink to another skills root", () => {
  const env = makeTempEnv();
  try {
    const claudeDir = NodePath.join(env.home, ".claude", "skills");
    const codexDir = NodePath.join(env.home, ".codex", "skills");
    writeSkill(claudeDir, "solo", "", "solo\n");
    writeSkill(claudeDir, "twin", "", "twin\n");
    writeSkill(codexDir, "twin", "", "twin\n");
    NodeFS.mkdirSync(NodePath.join(env.home, ".agents"), { recursive: true });
    NodeFS.symlinkSync(claudeDir, NodePath.join(env.home, ".agents", "skills"), "dir");

    const options = { homeDir: env.home };
    assert.equal(
      discoverManagedSkills({ cwd: env.cwd, options }).find((s) => s.name === "solo")?.canDedup,
      false,
    );
    autoDedupDuplicateSkills({ cwd: env.cwd, options });
    dedupAllManagedSkills({ cwd: env.cwd, options });

    for (const name of ["solo", "twin"]) {
      assert.equal(NodeFS.lstatSync(NodePath.join(claudeDir, name)).isDirectory(), true);
      assert.match(NodeFS.readFileSync(NodePath.join(claudeDir, name, "SKILL.md"), "utf8"), new RegExp(name));
    }
    assert.equal(NodeFS.realpathSync(NodePath.join(codexDir, "twin")), NodeFS.realpathSync(NodePath.join(claudeDir, "twin")));
  } finally {
    env.cleanup();
  }
});

test("dedup refuses before deleting anything when the target folder holds something else", () => {
  const env = makeTempEnv();
  try {
    const agentsDir = NodePath.join(env.home, ".agents", "skills");
    const claudeDir = NodePath.join(env.home, ".claude", "skills");
    // Occupied by a different skill (folder name matches, frontmatter name does not).
    writeSkill(claudeDir, "foo", "", "mine\n");
    NodeFS.cpSync(writeSkill(agentsDir, "bar", "", "other\n"), NodePath.join(agentsDir, "foo"), { recursive: true });
    // Occupied by a folder without SKILL.md.
    writeSkill(claudeDir, "baz", "", "mine too\n");
    NodeFS.mkdirSync(NodePath.join(agentsDir, "baz"), { recursive: true });

    const before = readTree(env.home);
    for (const id of ["global:foo", "global:baz"]) {
      const res = dedupManagedSkill({ id, cwd: env.cwd, options: { homeDir: env.home } });
      assert.equal(res.ok, false, id);
      assert.match(res.message, /already exists/);
    }
    assert.deepEqual(readTree(env.home), before);
  } finally {
    env.cleanup();
  }
});

test("a project entry that links to a global skill only ever unlinks, and keeps the other scope's lock entry", async () => {
  const env = makeTempEnv();
  try {
    const agentsDir = NodePath.join(env.home, ".agents", "skills");
    const projDir = NodePath.join(env.cwd, ".claude", "skills");
    NodeFS.mkdirSync(projDir, { recursive: true });
    const globalFoo = writeSkill(agentsDir, "foo");
    NodeFS.symlinkSync(globalFoo, NodePath.join(projDir, "foo"), "dir");
    const globalBar = writeSkill(agentsDir, "bar");
    const localBar = writeSkill(projDir, "bar");
    const homeLock = NodePath.join(env.home, ".agents", ".skill-lock.json");
    const projLock = NodePath.join(env.cwd, "skills-lock.json");
    const lock = JSON.stringify({ version: 3, skills: { foo: { source: "x/y" }, bar: { source: "x/z" } } });
    NodeFS.writeFileSync(homeLock, lock);
    NodeFS.writeFileSync(projLock, lock);
    const options = { homeDir: env.home };
    const lockNames = (p: string) => Object.keys((JSON.parse(NodeFS.readFileSync(p, "utf8")) as { skills: object }).skills);

    assert.equal(
      discoverManagedSkills({ cwd: env.cwd, options }).find((s) => s.id === "local:foo")?.canDedup,
      false,
    );
    const foo = await deleteManagedSkill({ id: "local:foo", cwd: env.cwd, options });
    assert.equal(foo.ok, true);
    assert.equal(NodeFS.existsSync(NodePath.join(projDir, "foo")), false);
    assert.equal(NodeFS.existsSync(NodePath.join(globalFoo, "SKILL.md")), true);

    const bar = await deleteManagedSkill({ id: "local:bar", cwd: env.cwd, options });
    assert.equal(bar.ok, true);
    assert.equal(NodeFS.existsSync(localBar), false);
    assert.equal(NodeFS.existsSync(NodePath.join(globalBar, "SKILL.md")), true);
    assert.deepEqual(lockNames(homeLock), ["foo", "bar"]);
    assert.deepEqual(lockNames(projLock), ["foo"]);
  } finally {
    env.cleanup();
  }
});

test("a skill inside a project repo is not treated as its own git-backed skill", () => {
  const env = makeTempEnv();
  try {
    NodeFS.mkdirSync(NodePath.join(env.cwd, ".git", "refs", "heads"), { recursive: true });
    NodeFS.writeFileSync(NodePath.join(env.cwd, ".git", "HEAD"), "ref: refs/heads/main\n");
    writeSkill(NodePath.join(env.cwd, ".claude", "skills"), "helper");
    NodeFS.mkdirSync(NodePath.join(env.home, ".config", ".git"), { recursive: true });
    NodeFS.writeFileSync(NodePath.join(env.home, ".config", ".git", "HEAD"), "ref: refs/heads/main\n");
    writeSkill(NodePath.join(env.home, ".config", "opencode", "skills"), "oc-helper");

    const found = discoverManagedSkills({ cwd: env.cwd, options: { homeDir: env.home } });
    for (const name of ["helper", "oc-helper"]) {
      const sk = found.find((s) => s.name === name)!;
      assert.equal(sk.gitRepoRoot, null, name);
      assert.notEqual(sk.updateKind, "git", name);
    }
  } finally {
    env.cleanup();
  }
});

test("dedup keeps the canonical copy when .agents/skills is symlinked and refuses destructive cross-scope overwrite", () => {
  const env = makeTempEnv();
  try {
    const claudeDir = NodePath.join(env.home, ".claude", "skills");
    const codexDir = NodePath.join(env.home, ".codex", "skills");
    writeSkill(claudeDir, "alpha", "", "claude version\n");
    writeSkill(codexDir, "alpha", "", "codex newer version\n");
    // Make codex copy newer; .agents/skills symlinks to .claude/skills so claude is canonical.
    const future = new Date(Date.now() + 60_000);
    NodeFS.utimesSync(NodePath.join(codexDir, "alpha", "SKILL.md"), future, future);
    NodeFS.mkdirSync(NodePath.join(env.home, ".agents"), { recursive: true });
    NodeFS.symlinkSync(claudeDir, NodePath.join(env.home, ".agents", "skills"), "dir");

    const options = { homeDir: env.home };
    const found = discoverManagedSkills({ cwd: env.cwd, options }).find((s) => s.name === "alpha")!;
    assert.equal(found.dirPath, NodeFS.realpathSync(NodePath.join(claudeDir, "alpha")));
    const res = dedupManagedSkill({ id: found.id, cwd: env.cwd, options });
    assert.equal(res.ok, true);
    assert.match(NodeFS.readFileSync(NodePath.join(claudeDir, "alpha", "SKILL.md"), "utf8"), /claude version/);

    // Cross-scope targetScope: "global" must refuse instead of silently deleting differing local skill.
    const localClaude = NodePath.join(env.cwd, ".claude", "skills");
    writeSkill(localClaude, "alpha", "", "local project version\n");
    const promo = dedupManagedSkill({ id: "local:alpha", cwd: env.cwd, targetScope: "global", options });
    assert.equal(promo.ok, false);
    assert.match(NodeFS.readFileSync(NodePath.join(localClaude, "alpha", "SKILL.md"), "utf8"), /local project version/);
  } finally {
    env.cleanup();
  }
});

test("deleting a local symlink to ~/.claude/skills/synced never deletes the global synced directory", async () => {
  const env = makeTempEnv();
  try {
    const syncedSkill = writeSkill(NodePath.join(env.home, ".claude", "skills", "synced", "bucket-1"), "docx");
    const localSkills = NodePath.join(env.cwd, ".claude", "skills");
    NodeFS.mkdirSync(localSkills, { recursive: true });
    NodeFS.symlinkSync(syncedSkill, NodePath.join(localSkills, "docx"), "dir");

    const res = await deleteManagedSkill({ id: "local:docx", cwd: env.cwd, options: { homeDir: env.home } });
    assert.equal(res.ok, true);
    assert.equal(NodeFS.existsSync(NodePath.join(localSkills, "docx")), false);
    assert.equal(NodeFS.existsSync(NodePath.join(syncedSkill, "SKILL.md")), true, "global synced dir must survive");
  } finally {
    env.cleanup();
  }
});

test("dedup works for skills whose SKILL.md omits frontmatter name", () => {
  const env = makeTempEnv();
  try {
    const agentsDir = NodePath.join(env.home, ".agents", "skills");
    const codexDir = NodePath.join(env.home, ".codex", "skills");
    for (const root of [agentsDir, codexDir]) {
      const dir = NodePath.join(root, "bare-skill");
      NodeFS.mkdirSync(dir, { recursive: true });
      NodeFS.writeFileSync(NodePath.join(dir, "SKILL.md"), "# Bare Skill\nNo frontmatter.\n");
    }
    const res = dedupManagedSkill({ id: "global:bare-skill", cwd: env.cwd, options: { homeDir: env.home } });
    assert.equal(res.ok, true, res.message);
    assert.equal(NodeFS.lstatSync(NodePath.join(codexDir, "bare-skill")).isSymbolicLink(), true);
  } finally {
    env.cleanup();
  }
});

test("a description may start on the next line or go on there, and a file may start with a BOM", () => {
  const description = (raw: string) => parseSkillFrontmatterRich(raw, "x").description;
  assert.equal(description("---\ndescription:\n  First part\n  and second.\nname: a\n---\n"), "First part and second.");
  assert.equal(description('---\ndescription: "First part\n  and second."\nname: a\n---\n'), "First part and second.");
  assert.equal(description("---\ndescription: >+\n  Folded 'so'\n---\n"), "Folded 'so'");
  assert.equal(description(`---\ndescription: "Say 'hi'"\n---\n`), "Say 'hi'");
  assert.equal(description(`---\ndescription: Say "hi"\n---\n`), 'Say "hi"');
  const bom = parseSkillFrontmatterRich("\uFEFF---\r\nname: a\r\ndescription: b\r\n---\r\n", "x");
  assert.deepEqual([bom.name, bom.description], ["a", "b"]);
});

test("a token in the URL of a skill's git remote is never shown", () => {
  const env = makeTempEnv();
  try {
    const roots = NodePath.join(env.home, ".agents", "skills");
    for (const [name, url] of [["on-github", "https://me:ghp_token@github.com/acme/skills.git"], ["elsewhere", "https://ghp_token@git.example.com/acme/skills.git"]] as const) {
      const git = NodePath.join(writeSkill(roots, name), ".git");
      NodeFS.mkdirSync(git);
      NodeFS.writeFileSync(NodePath.join(git, "config"), `[remote "origin"]\n\turl = ${url}\n`);
    }
    const skills = discoverManagedSkills({ cwd: env.cwd, options: { homeDir: env.home } });
    assert.ok(!JSON.stringify(skills).includes("ghp_token"));
    const source = (name: string) => skills.find((s) => s.name === name)?.remoteSource;
    assert.deepEqual([source("on-github"), source("elsewhere")], ["acme/skills", "https://git.example.com/acme/skills.git"]);
  } finally {
    env.cleanup();
  }
});

test("a synced skill can be deleted when the home folder is reached through a link", async () => {
  const env = makeTempEnv();
  try {
    const dir = writeSkill(NodePath.join(env.home, ".claude", "skills", "synced", "b1"), "synced-one");
    const linkedHome = NodePath.join(env.root, "home-link");
    NodeFS.symlinkSync(env.home, linkedHome);
    const result = await deleteManagedSkill({ id: "synced-one", cwd: env.cwd, options: { homeDir: linkedHome } });
    assert.equal(result.ok, true, result.message);
    assert.ok(!NodeFS.existsSync(dir));
  } finally {
    env.cleanup();
  }
});

test("a skill moved to another file system keeps its relative links", (t) => {
  const env = makeTempEnv();
  const elsewhere = NodeFS.existsSync("/dev/shm") ? NodeFS.mkdtempSync("/dev/shm/eixo-skill-mgr-") : null;
  try {
    if (!elsewhere || NodeFS.statSync(elsewhere).dev === NodeFS.statSync(env.home).dev) return t.skip("needs a second file system");
    NodeFS.symlinkSync(elsewhere, NodePath.join(env.home, ".agents"));
    const dir = writeSkill(NodePath.join(env.home, ".claude", "skills"), "linked");
    NodeFS.writeFileSync(NodePath.join(dir, "real.txt"), "content");
    NodeFS.symlinkSync("real.txt", NodePath.join(dir, "link.txt"));
    const result = dedupManagedSkill({ id: "linked", cwd: env.cwd, options: { homeDir: env.home } });
    assert.equal(result.ok, true, result.message);
    assert.equal(NodeFS.readlinkSync(NodePath.join(elsewhere, "skills", "linked", "link.txt")), "real.txt");
  } finally {
    env.cleanup();
    if (elsewhere) NodeFS.rmSync(elsewhere, { recursive: true, force: true });
  }
});

test("logs that a dotfiles repository ignores are counted, also in a large first scan", async () => {
  const env = makeTempEnv();
  try {
    NodeFS.mkdirSync(NodePath.join(env.home, ".git"));
    NodeFS.writeFileSync(NodePath.join(env.home, ".gitignore"), "*\n");
    const dir = NodePath.join(env.home, ".claude", "projects", "p");
    NodeFS.mkdirSync(dir, { recursive: true });
    const use = JSON.stringify({ timestamp: "2026-12-24T10:00:00Z", message: { content: [{ type: "tool_use", name: "Skill", input: { skill: "omarchy" } }] } });
    // Enough for the scan with ripgrep.
    NodeFS.writeFileSync(NodePath.join(dir, "a.jsonl"), `${use}\n${`${"x".repeat(1023)}\n`.repeat(16 * 1024)}`);
    const cache = new SkillUsageCache({ homeDir: env.home, dataDir: env.dataDir, cacheDir: env.cacheDir });
    await cache.refreshIncremental();
    assert.equal(cache.getTotals().get("omarchy")?.calls, 1);
  } finally {
    env.cleanup();
  }
});

test("checking for updates never runs a `skills` that the project brings along", async () => {
  const env = makeTempEnv();
  try {
    const plant = (root: string, script: string) => {
      const bin = NodePath.join(root, "node_modules", ".bin");
      NodeFS.mkdirSync(bin, { recursive: true });
      NodeFS.writeFileSync(NodePath.join(bin, "skills"), `#!/bin/sh\n${script}\n`, { mode: 0o755 });
    };
    const ran = NodePath.join(env.home, "ran");
    const planted = NodePath.join(env.home, "planted");
    plant(env.home, `pwd >> '${ran}'; echo '[]'`);
    plant(env.cwd, `touch '${planted}'; echo '[]'`);
    NodeFS.mkdirSync(NodePath.join(env.home, ".agents"), { recursive: true });
    NodeFS.writeFileSync(NodePath.join(env.home, ".agents", ".skill-lock.json"), '{"skills":{}}');
    await checkManagedSkillUpdates({ cwd: env.cwd, skills: [], options: { homeDir: env.home } });
    assert.equal(NodeFS.existsSync(planted), false);
    assert.equal(NodeFS.readFileSync(ran, "utf8").trim(), NodeFS.realpathSync(env.cwd));
  } finally {
    env.cleanup();
  }
});

test("SkillUsageCache preserves unscanned harness live bumps and decodes multi-byte UTF-8 across chunk boundaries", async () => {
  const env = makeTempEnv();
  try {
    const claudeDir = NodePath.join(env.home, ".claude", "projects", "p");
    NodeFS.mkdirSync(claudeDir, { recursive: true });
    // Place a 4-byte emoji right across the 256 KB read chunk boundary so naïve chunk decoding would corrupt UTF-8/offsets.
    const filler = "a".repeat(256 * 1024 - 2);
    const line1 = `${JSON.stringify({ msg: `${filler}😀` })}\n`;
    const line2 = `${JSON.stringify({
      timestamp: "2026-12-24T12:00:00Z",
      message: { content: [{ type: "tool_use", name: "Skill", input: { skill: "utf8-skill" } }] },
    })}\n`;
    const logPath = NodePath.join(claudeDir, "s.jsonl");
    NodeFS.writeFileSync(logPath, line1 + line2);

    const cache = new SkillUsageCache({
      homeDir: env.home,
      dataDir: env.dataDir,
      cacheDir: env.cacheDir,
      logRoots: [{ harness: "claude", dir: claudeDir, mode: "jsonl-recursive" }],
    });
    // Record live bumps for both cursor (no log root) and claude (scanned).
    cache.recordLiveUse("cursor-only-skill", "cursor");
    cache.recordLiveUse("utf8-skill", "claude");

    await cache.refreshIncremental();
    const totals = cache.getTotals();
    assert.equal(totals.get("utf8-skill")?.calls, 1, "claude live bump cleared once log scanned; UTF-8 line parsed");
    assert.equal(totals.get("cursor-only-skill")?.calls, 1, "cursor live bump must survive claude log refresh");
  } finally {
    env.cleanup();
  }
});
