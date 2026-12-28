/** What works before any prompt, so it costs nothing. */
import { expectReply, skip } from "../suite.mjs";

export const CUSTOMIZE_SKILL = "customize-eixo";
/** Both are in the config of the suite and switched off, so that no session has them unasked. */
export const OFF_SERVER = "e2e-off";
export const TOOL_SERVER = "e2e-tools";

/** Returns whether the harness can be used at all. */
export async function checkProbe(s) {
  let usable = false;
  const probe = await s.client.call("driver.probe", { driver: s.harness, cwd: s.root }, 30_000).catch((err) => ({ err }));
  const auth = await s.client.call("auth.status", { driver: s.harness, cwd: s.root }, 20_000).catch((err) => ({ err }));
  s.caps = probe.capabilities ?? {};
  const slugs = (probe.models ?? []).map((model) => model.slug);
  const isOther = (slug) => slug !== s.cfg.model && !slug.startsWith("auto-") && !slug.includes("orchestrator");
  s.altModel = slugs.find((slug) => slug === s.cfg.altModel && isOther(slug)) ?? slugs.find(isOther) ?? s.cfg.model;
  const test = () => {
    if (probe.err ?? auth.err) throw probe.err ?? auth.err;
    if (!probe.installed) throw new Error(`Not installed (status=${probe.status})`);
    if (auth.auth?.status === "unauthenticated") throw new Error(`Signed out: ${auth.hint || "sign in first"}`);
    if (slugs.length === 0) throw new Error("It has no models");
    usable = true;
    return `${slugs.length} models, auth=${auth.auth?.status ?? "unknown"}`;
  };
  if (s.wants("probe_auth")) await s.check("probe_auth", test);
  else test();
  return usable;
}

export function startupChecks(s) {
  const { client, harness } = s;

  s.lane(["usage_summary"], async (dir) => {
    await s.check("usage_summary", async () => {
      const u = await client.call("usage.summary", { driver: harness, cwd: dir, fresh: true }, 20_000);
      if (u?.driver !== harness) throw new Error(`It is about ${u?.driver}`);
      const windows = u.windows ?? [];
      if (windows.length === 0 && !u.spend) {
        if (u.unavailable?.reason === "unsupported" && (harness === "pi" || harness === "opencode")) {
          skip(u.unavailable.message || "quota limits are unsupported for this harness");
        }
        throw new Error(`No limits and no spend (source=${u.source || "none"}, unavailable=${JSON.stringify(u.unavailable)})`);
      }
      if (!u.quotaPill?.trim()) throw new Error("There is no text for the bar");
      if (u.spend && !(Number.isFinite(u.spend.todayCostUsd) && Number.isFinite(u.spend.monthCostUsd))) {
        throw new Error(`Invalid spend: ${JSON.stringify(u.spend)}`);
      }
      return `source=${u.source || "none"}, windows=${windows.length}, pill=${u.quotaPill}`;
    });
  });

  s.lane(["default_model", "skills_slash", "mcp_list_toggle", "harness_command"], async (dir) => {
    await s.check("default_model", async () => {
      const opened = await client.call("session.create", { driver: harness, cwd: dir });
      await s.closeSession(opened.sessionId);
      if (!opened.model) throw new Error("A session without a model got none");
      if (harness === "cursor" && opened.model === "auto-high") {
        throw new Error("Cursor's default became auto-high (Ultra) instead of default (Auto)");
      }
      return opened.modelName || opened.model;
    });

    await s.withSession(dir, {}, async (sessionId) => {
      const slash = async () => (await client.call("slash.list", { sessionId, query: "" })).items;

      await s.check("skills_slash", async () => {
        const name = `skill:${CUSTOMIZE_SKILL}`;
        const { skills } = await client.call("skills.list", { cwd: dir, autoDedup: false });
        if (!skills.some((skill) => skill.name === CUSTOMIZE_SKILL)) throw new Error(`skills.list has no ${CUSTOMIZE_SKILL}`);
        const items = await slash();
        if (!items.some((item) => item.name === name)) throw new Error(`slash.list has no ${name}`);
        return `${skills.length} skills, ${items.length} commands`;
      });

      await s.check("mcp_list_toggle", async () => {
        const stateOf = ({ servers }) => servers.find((server) => server.name === OFF_SERVER)?.enabled;
        const toggle = async (enabled) => stateOf(await client.call("mcp.toggle", { sessionId, name: OFF_SERVER, enabled }));
        const listed = await client.call("mcp.list", { sessionId });
        if (stateOf(listed) !== false) throw new Error(`${OFF_SERVER} should be listed and off`);
        if ((await toggle(true)) !== true || (await toggle(false)) !== false) throw new Error(`Toggling ${OFF_SERVER} had no effect`);
        return `${listed.servers.length} servers`;
      });

      await s.check("harness_command", async () => {
        // Commands that the harness answers itself. A model that got them as a prompt says something else.
        const [command, answer] =
          {
            claudeAgent: ["//context", /context usage[\s\S]*system prompt/i],
            codex: ["//goal", /^no goal is set/i],
            antigravity: ["//usage", /limit remaining/i],
          }[harness] ?? skip("has no command but /compact");
        // The first message is the one that we would put our instructions in front of.
        const { reply } = await s.ask(sessionId, command, { cost: 0 });
        expectReply(reply, answer, `${command} was not answered by the harness`);
        const items = await slash();
        const listed = items.filter((item) => item.offered).map((item) => item.name);
        if (!listed.includes(command.slice(2))) throw new Error(`${command} is not listed: ${listed.join(", ")}`);
        const skills = new Set(items.filter((item) => item.source === "skill").map((item) => item.name.slice(6)));
        const offeredSkills = listed.filter((name) => skills.has(name));
        if (offeredSkills.length > 0) throw new Error(`skills offered as commands: ${offeredSkills.join(", ")}`);
        return `${command} answered by the harness, ${listed.length} offered`;
      });
    });
  });
}
