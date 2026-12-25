// The skill that comes with eixo and explains how to customize it. Harnesses get it through options of
// their own, for what eixo starts: outside of it the skill would only be in the way, so nothing is
// written into the user's skill folders. Cursor and OpenCode have no such option that we can reach;
// there `/skill:customize-eixo` runs it.
import * as NodeFS from "node:fs";
import * as NodePath from "node:path";

export const CUSTOMIZE_SKILL = "customize-eixo";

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
