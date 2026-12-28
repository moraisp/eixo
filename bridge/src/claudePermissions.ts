// Lets Claude's own safety checks, commands in Plan, native compaction/recovery settings, the user's
// rules and the skill that comes with eixo work directly on Claude's SDK query runner without modifying `vendor/t3code`.
import * as Effect from "effect/Effect";
import * as Layer from "effect/Layer";

import * as ClaudeAdapterSupport from "../../vendor/t3code/apps/server/src/orchestration-v2/Adapters/ClaudeAdapterSupport.ts";
import {
  mergeClaudeNativeSettings,
  parseClaudeSettingsObject,
  type ClaudeNativeSettingsInput,
} from "./harnessConfig.ts";
import { surfacedRemovalReason } from "./permissionPolicy.ts";

type QueryOptions = ClaudeAdapterSupport.ClaudeAgentSdkQueryOpenInput["options"];
type CanUseTool = NonNullable<QueryOptions["canUseTool"]>;
type Settings = QueryOptions["settings"];

/**
 * The same settings, with Claude's own reviewer off in Plan. It is on by default, and then commands
 * that change something run in Plan without the user being asked. Settings may be JSON or a file.
 */
export function askInPlan(settings: Settings): Exclude<Settings, string | undefined> {
  return { ...parseClaudeSettingsObject(settings), useAutoModeDuringPlan: false };
}

/** The same callback, with nothing in the request that would make upstream answer in the user's place. */
export function surfaceSafetyPrompts(canUseTool: CanUseTool): CanUseTool {
  return (toolName, input, options) => {
    const reason = surfacedRemovalReason(options.decisionReason);
    // "Always" may allow this tool, but not move Claude to another mode behind the user's back.
    const suggestions = options.suggestions?.filter((suggestion) => suggestion.type !== "setMode");
    return canUseTool(toolName, input, {
      ...options,
      ...(suggestions ? { suggestions } : {}),
      // A removal is worth a look every time, so it comes without "for this session".
      ...(reason === null ? {} : { decisionReason: reason, suppressAlwaysAllowRule: true }),
    });
  };
}

/** The same system prompt with the session's rules at its end. */
function appendRules(
  systemPrompt: QueryOptions["systemPrompt"],
  rules: string | null,
): QueryOptions["systemPrompt"] {
  if (!rules || typeof systemPrompt !== "object" || !("type" in systemPrompt) || systemPrompt.type !== "preset") {
    return systemPrompt;
  }
  return { ...systemPrompt, append: [systemPrompt.append, rules].filter(Boolean).join("\n\n") };
}

export interface ClaudeQueryRunnerHooks {
  readonly getRules?: (threadId: string) => string | null;
  /** Folders that Claude loads as plugins, for this session only. A skill's own folder is one, too. */
  readonly getPlugins?: (threadId: string) => ReadonlyArray<string>;
  readonly getNativeSettings?: (threadId: string) => ClaudeNativeSettingsInput | null;
  readonly onPreToolUse?: (
    threadId: string,
    toolName: string,
    input: Record<string, unknown>,
  ) => ((allowed: boolean) => void) | void;
  readonly onQueryOpened?: (
    threadId: string,
    query: ClaudeAdapterSupport.ClaudeAgentSdkQuerySession,
  ) => void;
  readonly onQueryClosed?: (
    threadId: string,
    query: ClaudeAdapterSupport.ClaudeAgentSdkQuerySession,
  ) => void;
}

export function makeClaudeQueryRunnerLayer(hooks: ClaudeQueryRunnerHooks = {}) {
  return Layer.effect(
    ClaudeAdapterSupport.ClaudeAgentSdkQueryRunner,
    Effect.map(ClaudeAdapterSupport.ClaudeAgentSdkQueryRunner, (runner) =>
      ClaudeAdapterSupport.ClaudeAgentSdkQueryRunner.of({
        ...runner,
        open: (input) => {
          const { canUseTool, settings } = input.options;
          const rules = input.untracked ? null : hooks.getRules?.(input.threadId) ?? null;
          const systemPrompt = appendRules(input.options.systemPrompt, rules);
          const plugins = input.untracked ? [] : hooks.getPlugins?.(input.threadId) ?? [];
          const nativeCfg = input.untracked ? null : hooks.getNativeSettings?.(input.threadId) ?? null;
          const mergedSettings = nativeCfg
            ? mergeClaudeNativeSettings(askInPlan(settings), nativeCfg)
            : askInPlan(settings);
          return runner
            .open({
              ...input,
              options: {
                ...input.options,
                settings: mergedSettings,
                ...(systemPrompt === undefined ? {} : { systemPrompt }),
                ...(plugins.length === 0
                  ? {}
                  : {
                      plugins: [
                        ...(input.options.plugins ?? []),
                        ...plugins.map((path) => ({ type: "local" as const, path })),
                      ],
                    }),
                ...(canUseTool === undefined
                  ? {}
                  : {
                      canUseTool: async (toolName, toolInput, options) => {
                        const finish =
                          !input.untracked && toolInput && typeof toolInput === "object"
                            ? hooks.onPreToolUse?.(input.threadId, toolName, toolInput as Record<string, unknown>)
                            : undefined;
                        try {
                          const decision = await surfaceSafetyPrompts(canUseTool)(toolName, toolInput, options);
                          finish?.(decision?.behavior === "allow");
                          return decision;
                        } catch (err) {
                          finish?.(false);
                          throw err;
                        }
                      },
                    }),
              },
            })
            .pipe(
              Effect.map((query) => {
                if (input.untracked) return query;
                const wrapped: ClaudeAdapterSupport.ClaudeAgentSdkQuerySession = {
                  ...query,
                  close: query.close.pipe(
                    Effect.ensuring(Effect.sync(() => hooks.onQueryClosed?.(input.threadId, wrapped))),
                  ),
                };
                hooks.onQueryOpened?.(input.threadId, wrapped);
                return wrapped;
              }),
            );
        },
      }),
    ),
  ).pipe(Layer.provide(ClaudeAdapterSupport.layerQueryRunner));
}
