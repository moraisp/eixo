// The skill that comes with eixo and explains how to customize it. Harnesses get it in ways of their
// own, for what eixo starts: outside of it the skill would only be in the way, so nothing is written
// into the user's folders.
import * as NodeFS from "node:fs";
import NodeFSPromises from "node:fs/promises";
import * as NodeModule from "node:module";
import * as NodeOS from "node:os";
import * as NodePath from "node:path";

import { resolveDisabledSkills } from "./skillsMcpBridge.ts";

export const CUSTOMIZE_SKILL = "customize-eixo";

/** The folder of the skill, or null if it is switched off. */
export function customizeSkillDir(paths: { readonly configDir: string; readonly skillsDir: string }, cwd: string): string | null {
  if (resolveDisabledSkills(paths.configDir, cwd).includes(CUSTOMIZE_SKILL)) return null;
  const directory = NodePath.join(paths.skillsDir, CUSTOMIZE_SKILL);
  return NodeFS.existsSync(directory) ? directory : null;
}

/**
 * Puts the skill into agy's profile as a plugin, before agy starts, or takes it away if there is none.
 * It is a copy, as agy reads nothing through links that leave the profile.
 */
export function syncAntigravitySkill(profileDirectory: string, skillDirectory: string | null): void {
  const plugin = NodePath.join(profileDirectory, "config", "plugins", CUSTOMIZE_SKILL);
  NodeFS.rmSync(plugin, { recursive: true, force: true });
  if (!skillDirectory) return;
  NodeFS.cpSync(skillDirectory, NodePath.join(plugin, "skills", CUSTOMIZE_SKILL), { recursive: true });
  const manifest = { name: CUSTOMIZE_SKILL, version: "1.0.0", description: "How to customize eixo" };
  NodeFS.writeFileSync(NodePath.join(plugin, "plugin.json"), `${JSON.stringify(manifest, null, 2)}\n`);
}

function defaultOpenCodeConfigDir(): string {
  const xdg = process.env.XDG_CONFIG_HOME?.trim();
  return NodePath.join(xdg || NodePath.join(NodeOS.homedir(), ".config"), "opencode");
}

function syncSymlinks(targetDir: string, entries: ReadonlyMap<string, string>): void {
  NodeFS.mkdirSync(targetDir, { recursive: true, mode: 0o700 });
  for (const name of NodeFS.readdirSync(targetDir)) {
    if (entries.has(name)) continue;
    const existing = NodePath.join(targetDir, name);
    try {
      if (NodeFS.lstatSync(existing).isSymbolicLink()) NodeFS.unlinkSync(existing);
    } catch {}
  }
  for (const [name, source] of entries) {
    const dest = NodePath.join(targetDir, name);
    try {
      if (NodeFS.lstatSync(dest).isSymbolicLink() && NodeFS.readlinkSync(dest) === source) continue;
    } catch {}
    NodeFS.rmSync(dest, { recursive: true, force: true });
    NodeFS.symlinkSync(source, dest);
  }
}

/**
 * A config folder for OpenCode with the skill in it, or null if there is none. OpenCode 2 treats
 * `OPENCODE_CONFIG_DIR` as a replacement for `~/.config/opencode` (not additive as 1.x did), so we
 * mirror the user's config entries via symlinks and merge their `skills/` with `customize-eixo`,
 * without writing into their own config folder.
 */
export function openCodeConfigDir(
  runtimeDir: string,
  skillDirectory: string | null,
  userConfigDir: string = defaultOpenCodeConfigDir(),
): string | null {
  if (!skillDirectory) return null;
  const directory = NodePath.join(runtimeDir, "opencode");
  const topEntries = new Map<string, string>();
  const skillEntries = new Map<string, string>();
  const resolvedOut = NodePath.resolve(directory);
  const resolvedUser = userConfigDir ? NodePath.resolve(userConfigDir) : "";
  if (resolvedUser && resolvedUser !== resolvedOut && NodeFS.existsSync(resolvedUser)) {
    try {
      for (const entry of NodeFS.readdirSync(resolvedUser)) {
        if (entry === "skills") continue;
        topEntries.set(entry, NodePath.join(resolvedUser, entry));
      }
      const userSkills = NodePath.join(resolvedUser, "skills");
      if (NodeFS.existsSync(userSkills) && NodeFS.statSync(userSkills).isDirectory()) {
        for (const entry of NodeFS.readdirSync(userSkills)) {
          skillEntries.set(entry, NodePath.join(userSkills, entry));
        }
      }
    } catch {}
  }
  skillEntries.set(CUSTOMIZE_SKILL, skillDirectory);
  syncSymlinks(directory, topEntries);
  syncSymlinks(NodePath.join(directory, "skills"), skillEntries);
  return directory;
}

/**
 * For the SDK worker of Cursor, before it loads the SDK, which reads only fixed folders:
 * `~/.cursor/skills` lists as if the skill were in it. The SDK joins the name to the folder, so a name
 * that leads out of there gives the real path, and that is what the model gets to know.
 */
export function installCursorSkill(skillDirectory: string | null): void {
  if (!skillDirectory) return;
  const folder = NodePath.join(NodeOS.homedir(), ".cursor", "skills");
  const isFolder = (path: unknown) => typeof path === "string" && NodePath.resolve(path) === folder;
  // The SDK skips names that begin with a dot.
  const name = `eixo/../${NodePath.relative(folder, skillDirectory)}`;
  const skill = { name, isDirectory: () => true, isFile: () => false, isSymbolicLink: () => false };
  const { readdir, realpath } = NodeFSPromises;
  NodeFSPromises.realpath = (async (path: string, options?: BufferEncoding) =>
    isFolder(path) ? realpath(path, options).catch(() => folder) : realpath(path, options)) as typeof realpath;
  NodeFSPromises.readdir = (async (path: string, options: { withFileTypes: true }) =>
    isFolder(path) && options?.withFileTypes
      ? [...(await readdir(path, options).catch(() => [])), skill]
      : readdir(path, options)) as unknown as typeof readdir;
  NodeModule.syncBuiltinESMExports();
}
