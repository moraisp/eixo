import * as NodeModule from "node:module";

let hooksInstalled = false;

const ORCHESTRATION_SUFFIX = "/packages/provider-core/src/server/orchestrationInstructions.ts";
const RUNTIME_SUFFIX = "/packages/provider-core/src/server/runtimeInstructions.ts";

/**
 * Strips unimplemented upstream desktop-only MCP tool prompt constants (`t3_background_wait`,
 * `send_to_user`) hardcoded in ClaudeAdapter.ts without modifying `vendor/t3code`.
 */
export function stripUnimplementedClaudeAdapterInstructions(source: string): string {
  return source
    .replace(
      /const CLAUDE_BACKGROUND_WAIT_INSTRUCTIONS = `[\s\S]*?`;/u,
      'const CLAUDE_BACKGROUND_WAIT_INSTRUCTIONS = "";',
    )
    .replace(
      /const CLAUDE_SEND_TO_USER_INSTRUCTIONS = `[\s\S]*?`;/u,
      'const CLAUDE_SEND_TO_USER_INSTRUCTIONS = "";',
    )
    .replace("means T3 Code moved it", "means eixo moved it")
    .replace('"T3 could not confirm Claude bypass', '"eixo could not confirm Claude bypass');
}

/** Lets agy take the session's rules with its system prompt, where upstream has its note on pull requests. */
function passRulesToAntigravity(source: string): string {
  return source.replace(
    "sessionSystemPromptAppend: PULL_REQUEST_LINKING_INSTRUCTIONS,",
    "sessionSystemPromptAppend: input.runtimePolicy.tuiRules ?? PULL_REQUEST_LINKING_INSTRUCTIONS,",
  );
}

/** Changes to the upstream adapters. One that no longer matches does nothing, so a test runs each on the real file. */
const ADAPTER_PATCHES: ReadonlyArray<readonly [suffix: string, patch: (source: string) => string]> = [
  ["/apps/server/src/orchestration-v2/Adapters/ClaudeAdapter.ts", stripUnimplementedClaudeAdapterInstructions],
  ["/apps/server/src/orchestration-v2/Adapters/AntigravityAdapter.ts", passRulesToAntigravity],
];

/** The source of an upstream module as we run it. */
export function patchAdapter(url: string, source: string): string {
  const patch = ADAPTER_PATCHES.find(([suffix]) => url.endsWith(suffix))?.[1];
  return patch ? patch(source) : source;
}

/**
 * Redirects the upstream prompt-instruction modules to eixo's trimmed implementations
 * without modifying `vendor/t3code`. Must run before importing `bridge.ts` or any provider
 * adapter so every provider receives only instructions for capabilities eixo implements.
 */
export function installTuiInstructionHooks(): void {
  if (hooksInstalled) return;
  hooksInstalled = true;
  if (typeof NodeModule.registerHooks !== "function") return;

  const packages = new Map<string, NodeModule.ResolveFnOutput>();

  /**
   * What Node would find, without asking it again: a file by its full name is where the import says, and a package is
   * the same for all files of a folder. Node looks through folders and links for each of some 9000 imports, a fifth
   * of the time that the daemon takes to start. Not for imports of our own files, which may cross a link.
   */
  const resolveQuickly: NodeModule.ResolveHookSync = (specifier, context, nextResolve) => {
    const parent = context.parentURL;
    if (!parent || !/^file:.*\/(?:node_modules|vendor)\//u.test(parent) || !context.conditions.includes("import")) {
      return nextResolve(specifier, context);
    }
    if (/^\.\.?\/.*\.(?:ts|js|mjs)$/u.test(specifier)) return { url: new URL(specifier, parent).href, shortCircuit: true };
    const key = `${parent.slice(0, parent.lastIndexOf("/"))} ${specifier}`;
    let found = packages.get(key);
    if (!found) {
      found = { ...nextResolve(specifier, context), shortCircuit: true };
      packages.set(key, found);
    }
    return found;
  };

  const tuiOrchestrationUrl = new URL("./tuiOrchestrationInstructions.ts", import.meta.url).href;
  const tuiRuntimeUrl = new URL("./tuiRuntimeInstructions.ts", import.meta.url).href;

  NodeModule.registerHooks({
    resolve(specifier, context, nextResolve) {
      const resolved = resolveQuickly(specifier, context, nextResolve);
      if (resolved.url.endsWith(ORCHESTRATION_SUFFIX)) {
        return { url: tuiOrchestrationUrl, shortCircuit: true };
      }
      if (resolved.url.endsWith(RUNTIME_SUFFIX)) {
        return { url: tuiRuntimeUrl, shortCircuit: true };
      }
      return resolved;
    },
    load(url, context, nextLoad) {
      const loaded = nextLoad(url, context);
      if (!loaded.source || !ADAPTER_PATCHES.some(([suffix]) => url.endsWith(suffix))) return loaded;
      const raw =
        typeof loaded.source === "string"
          ? loaded.source
          : Buffer.from(loaded.source as Uint8Array).toString("utf8");
      const patched = patchAdapter(url, raw);
      return patched === raw ? loaded : { ...loaded, source: patched };
    },
  });
}
