import assert from "node:assert/strict";
import * as NodeFS from "node:fs";
import * as NodeOS from "node:os";
import * as NodePath from "node:path";
import test from "node:test";

import { ProviderDriverKind, type ServerProviderModel, defaultInstanceIdForDriver } from "@t3tools/contracts";

import {
  ANTIGRAVITY_COLD_FALLBACK_MODELS,
  filterVisibleModels,
  formatAntigravityModelLabel,
  readDriverModelsCache,
  resolveAntigravityProSubagentModel,
  resolveModelAndTraits,
  rewriteAntigravityProToolArgs,
  selectCheapTitleModelSelection,
  writeDriverModelsCache,
} from "../src/modelResolver.ts";

const sampleModels = [
  {
    slug: "gpt-6.3-astra",
    name: "GPT-6.3 Astra",
    isCustom: false,
    isDefault: true,
    capabilities: {
      optionDescriptors: [
        {
          id: "reasoningEffort",
          label: "Effort",
          type: "select" as const,
          role: "reasoning" as const,
          currentValue: "medium",
          options: [
            { id: "low", label: "Low" },
            { id: "medium", label: "Medium", isDefault: true },
            { id: "high", label: "High" },
            { id: "xhigh", label: "Extra High" },
          ],
        },
        {
          id: "serviceTier",
          label: "Speed",
          type: "select" as const,
          currentValue: "default",
          options: [
            { id: "default", label: "Normal", isDefault: true },
            { id: "priority", label: "Fast" },
            { id: "ultrafast", label: "Ultrafast" },
          ],
        },
      ],
    },
  },
  {
    slug: "claude-opus-5-6",
    name: "Claude Opus 5.6",
    aliases: ["opus", "opus-5.6"],
    isCustom: false,
    capabilities: {
      optionDescriptors: [
        { id: "fastMode", label: "Fast mode", type: "boolean" as const, currentValue: false },
      ],
    },
  },
  {
    slug: "claude-opus-4-6",
    name: "Claude Opus 4.6",
    isCustom: false,
    capabilities: null,
  },
] as any;

test("modelResolver resolves aliases, effort, speed, and cold-start fallback", () => {
  const cold = resolveModelAndTraits({
    driverKind: "antigravity",
    providerDisplayName: "Antigravity",
    models: [],
    fallbackModels: [
      {
        slug: "gemini-3.8-flash-high",
        name: "Gemini 3.8 Flash (High)",
        isCustom: false,
        isDefault: true,
        capabilities: null,
      } as any,
    ],
    requestedModel: "neon",
    requestedEffort: "high",
  });
  assert.equal(cold.model, "gemini-4-neon");
  assert.equal(cold.effort, "high");

  const coldDefault = resolveModelAndTraits({
    driverKind: "antigravity",
    providerDisplayName: "Antigravity",
    models: [],
    fallbackModels: [
      {
        slug: "gemini-3.8-flash-high",
        name: "Gemini 3.8 Flash (High)",
        isCustom: false,
        isDefault: true,
        capabilities: null,
      } as any,
    ],
  });
  assert.equal(coldDefault.model, "antigravity-default");

  const codex = resolveModelAndTraits({
    driverKind: "codex",
    providerDisplayName: "Codex",
    models: [sampleModels[0]],
    requestedEffort: "xhigh",
    requestedSpeed: "ultra",
  });
  assert.equal(codex.model, "gpt-6.3-astra");
  assert.equal(codex.effort, "xhigh");
  assert.equal(codex.options.some((o) => o.id === "reasoningEffort" && o.value === "xhigh"), true);

  const codexFast = resolveModelAndTraits({
    driverKind: "codex",
    providerDisplayName: "Codex",
    models: [sampleModels[0]],
    requestedSpeed: "fast",
  });
  assert.equal(codexFast.options.some((o) => o.id === "serviceTier" && o.value === "priority"), true);

  const claudeFastOff = resolveModelAndTraits({
    driverKind: "claudeAgent",
    providerDisplayName: "Claude",
    models: sampleModels.slice(1),
    requestedModel: "opus",
    requestedSpeed: "off",
  });
  assert.equal(claudeFastOff.options.some((o) => o.id === "fastMode" && o.value === false), true);
  assert.equal(claudeFastOff.speed, "normal");

  const fallbackMatch = resolveModelAndTraits({
    driverKind: "antigravity",
    providerDisplayName: "Antigravity",
    models: [],
    fallbackModels: [
      { slug: "gemini-3.8-flash-high", name: "Gemini 3.8 Flash (High)", isCustom: false, isDefault: true, capabilities: null } as any,
      { slug: "gemini-4-carbon", name: "Gemini 4 Carbon", isCustom: false, capabilities: null } as any,
    ],
    requestedModel: "carbon",
  });
  assert.equal(fallbackMatch.model, "gemini-4-carbon");

  const claude = resolveModelAndTraits({
    driverKind: "claudeAgent",
    providerDisplayName: "Claude",
    models: sampleModels.slice(1),
    requestedModel: "opus",
    requestedSpeed: "fast",
  });
  assert.equal(claude.model, "claude-opus-5-6");
  assert.equal(claude.options.some((o) => o.id === "fastMode" && o.value === true), true);
  assert.equal(claude.ambiguousCandidates.length, 0);

  const amb = resolveModelAndTraits({
    driverKind: "claudeAgent",
    providerDisplayName: "Claude",
    models: sampleModels.slice(1),
    requestedModel: "claude-opus",
  });
  assert.ok(amb.ambiguousCandidates.length >= 2);

  // An old version that no list shows does not make the choice open.
  const codexModels = ["gpt-6-luna", "gpt-5.6-luna", "gpt-5.5-luna"].map(
    (slug, at) => ({ slug, name: slug, isCustom: false, isLegacy: at > 0, capabilities: null }) as any,
  );
  for (const [models, fallbackModels] of [[codexModels, []], [[], codexModels]] as const) {
    const resolve = (requestedModel: string) =>
      resolveModelAndTraits({ driverKind: "codex", providerDisplayName: "Codex", models, fallbackModels, requestedModel });
    assert.equal(resolve("luna").model, "gpt-6-luna");
    assert.deepEqual(resolve("luna").ambiguousCandidates, []);
    assert.equal(resolve("5.6-luna").model, "gpt-5.6-luna");
    assert.deepEqual(resolve("5.6-luna").ambiguousCandidates, []);
  }

  // Lazy-probed Antigravity models inherit sibling thought_level options before first selection.
  const agyLazy = resolveModelAndTraits({
    driverKind: "antigravity",
    providerDisplayName: "Antigravity",
    models: [
      {
        slug: "gemini-4-neon",
        name: "Gemini Neon",
        isCustom: false,
        isDefault: true,
        capabilities: {
          optionDescriptors: [
            {
              id: "thought_level",
              label: "Thinking Level",
              type: "select" as const,
              role: "reasoning" as const,
              currentValue: "high",
              options: [
                { id: "low", label: "Low" },
                { id: "medium", label: "Medium" },
                { id: "high", label: "High" },
                { id: "xhigh", label: "Extra" },
              ],
            },
          ],
        },
      },
      {
        slug: "gemini-helium",
        name: "Gemini Helium",
        isCustom: false,
        capabilities: { optionDescriptors: [] },
      },
    ] as any,
    requestedModel: "gemini-helium",
    requestedEffort: "xhigh",
  });
  assert.equal(agyLazy.model, "gemini-helium");
  assert.equal(agyLazy.effort, "xhigh");
  assert.equal(agyLazy.options.some((o) => o.id === "thought_level" && o.value === "xhigh"), true);

  // acpRegistry models with shared mode descriptor still inherit sibling reasoning options.
  const acpShared = resolveModelAndTraits({
    driverKind: "acpRegistry",
    providerDisplayName: "ACP",
    models: [
      {
        slug: "agent-a",
        name: "Agent A",
        isCustom: false,
        isDefault: true,
        capabilities: {
          optionDescriptors: [
            { id: "mode", label: "Mode", type: "select" as const, options: [{ id: "code", label: "Code" }] },
            {
              id: "thought_level",
              label: "Thinking",
              type: "select" as const,
              role: "reasoning" as const,
              currentValue: "medium",
              options: [
                { id: "low", label: "Low" },
                { id: "medium", label: "Medium" },
                { id: "high", label: "High" },
              ],
            },
          ],
        },
      },
      {
        slug: "agent-b",
        name: "Agent B",
        isCustom: false,
        capabilities: {
          optionDescriptors: [
            { id: "mode", label: "Mode", type: "select" as const, options: [{ id: "code", label: "Code" }] },
          ],
        },
      },
    ] as any,
    requestedModel: "agent-b",
    requestedEffort: "high",
  });
  assert.equal(acpShared.model, "agent-b");
  assert.equal(acpShared.effort, "high");
  assert.equal(acpShared.options.some((o) => o.id === "thought_level" && o.value === "high"), true);

  // Populated non-ACP catalog clears stale effort when switching to a model without reasoning.
  const codexNoEff = resolveModelAndTraits({
    driverKind: "codex",
    providerDisplayName: "Codex",
    models: [
      sampleModels[0],
      { slug: "fast-no-eff", name: "Fast No Eff", isCustom: false, capabilities: { optionDescriptors: [] } },
    ] as any,
    requestedModel: "fast-no-eff",
    requestedEffort: "xhigh",
  });
  assert.equal(codexNoEff.effort, null);

  // Antigravity Orchestrator models do NOT inherit sibling thought_level options.
  const agyOrch = resolveModelAndTraits({
    driverKind: "antigravity",
    providerDisplayName: "Antigravity",
    models: [
      {
        slug: "gemini-4-neon",
        name: "Gemini Neon",
        isCustom: false,
        isDefault: true,
        capabilities: {
          optionDescriptors: [
            {
              id: "thought_level",
              label: "Thinking Level",
              type: "select" as const,
              role: "reasoning" as const,
              currentValue: "high",
              options: [
                { id: "low", label: "Low" },
                { id: "medium", label: "Medium" },
                { id: "high", label: "High" },
                { id: "xhigh", label: "Extra" },
              ],
            },
          ],
        },
      },
      {
        slug: "gemini-pro-orchestrator-neon",
        name: "Orchestrator (Neon)",
        isCustom: false,
        capabilities: { optionDescriptors: [] },
      },
      {
        slug: "gemini-pro-orchestrator",
        name: "Orchestrator (Carbon)",
        isCustom: false,
        capabilities: { optionDescriptors: [] },
      },
    ] as any,
    requestedModel: "orchestrator",
    requestedEffort: "xhigh",
  });
  assert.equal(agyOrch.model, "gemini-pro-orchestrator-neon");
  assert.equal(agyOrch.effort, null);
  assert.equal(agyOrch.options.length, 0);

  assert.equal(
    formatAntigravityModelLabel("gemini-4-neon", "xhigh"),
    "Gemini Neon (XHigh)",
  );
});

test("Antigravity cold fallback catalog, legacy filtering, and driver-models disk cache", () => {
  const slugs = ANTIGRAVITY_COLD_FALLBACK_MODELS.map((m) => m.slug);
  assert.deepEqual(slugs, [
    "gemini-4-neon",
    "gemini-4-carbon",
    "gemini-helium",
    "gemini-4-hydrogen",
    "gemini-pro-orchestrator-neon",
    "gemini-pro-orchestrator",
    "claude-opus-5-5",
    "claude-sonnet-5-5",
  ]);
  assert.ok(!slugs.some((s) => s.includes("3.8-flash") || s.includes("3.7-flash")));

  const mixed = [
    { slug: "current-a", name: "Current A", isCustom: false, capabilities: null },
    { slug: "legacy-b", name: "Legacy B", isCustom: false, isLegacy: true, capabilities: null },
  ] as any;
  assert.deepEqual(
    filterVisibleModels(mixed, "current-a").map((m) => m.slug),
    ["current-a"],
  );
  assert.deepEqual(
    filterVisibleModels(mixed, "legacy-b").map((m) => m.slug),
    ["current-a", "legacy-b"],
  );

  const tmpDir = NodeFS.mkdtempSync(NodePath.join(NodeOS.tmpdir(), "eixo-models-cache-"));
  try {
    const cacheFile = NodePath.join(tmpDir, "cache", "driver-models.json");
    const map = new Map([["antigravity", ANTIGRAVITY_COLD_FALLBACK_MODELS]]);
    writeDriverModelsCache(cacheFile, map);
    const stat = NodeFS.statSync(cacheFile);
    assert.equal(stat.mode & 0o777, 0o600);
    const loaded = readDriverModelsCache(cacheFile);
    assert.deepEqual(
      loaded.get("antigravity")?.map((m) => m.slug),
      slugs,
    );
  } finally {
    NodeFS.rmSync(tmpDir, { recursive: true, force: true });
  }
});

test("Cursor default model picks 'default' (Auto) instead of 'auto-high' (Ultra), and handles reasoning_effort + fastMode", () => {
  const cursorCatalog = [
    { slug: "auto-high", name: "Ultra", isCustom: false, capabilities: { optionDescriptors: [] } },
    { slug: "auto-medium", name: "Smart", isCustom: false, capabilities: { optionDescriptors: [] } },
    { slug: "default", name: "Auto", isCustom: false, capabilities: { optionDescriptors: [] } },
    {
      slug: "grok-4.7",
      name: "Grok 4.7",
      isCustom: false,
      capabilities: {
        optionDescriptors: [
          { id: "fastMode", label: "Fast", type: "boolean", currentValue: false },
          {
            id: "reasoning_effort",
            label: "Effort",
            type: "select",
            currentValue: "high",
            options: [
              { id: "low", label: "Low" },
              { id: "medium", label: "Medium" },
              { id: "high", label: "High", isDefault: true },
            ],
          },
        ],
      },
    },
  ] as any;

  // No requestedModel -> must pick Auto ("default"), never Ultra ("auto-high")!
  const def = resolveModelAndTraits({
    driverKind: "cursor",
    providerDisplayName: "Grok Build",
    models: cursorCatalog,
  });
  assert.equal(def.model, "default");
  assert.equal(def.modelName, "Auto");

  // Explicit "auto" alias resolves cleanly to "default"
  const autoRes = resolveModelAndTraits({
    driverKind: "cursor",
    providerDisplayName: "Grok Build",
    models: cursorCatalog,
    requestedModel: "auto",
  });
  assert.equal(autoRes.model, "default");

  // Cursor reasoning_effort + fastMode boolean options resolve cleanly
  const grok = resolveModelAndTraits({
    driverKind: "cursor",
    providerDisplayName: "Grok Build",
    models: cursorCatalog,
    requestedModel: "grok-4.7",
    requestedEffort: "medium",
    requestedSpeed: "fast",
  });
  assert.equal(grok.model, "grok-4.7");
  assert.equal(grok.effort, "medium");
  assert.equal(grok.speed, "fast");
  assert.deepEqual(grok.options, [
    { id: "reasoning_effort", value: "medium" },
    { id: "fastMode", value: true },
  ]);
});

test("selectCheapTitleModelSelection stays within the active provider on OpenCode and Pi across empty, mismatched, and same-prefix catalogs", () => {
  const opencodeInstance = defaultInstanceIdForDriver(ProviderDriverKind.make("opencode"));
  const piInstance = defaultInstanceIdForDriver(ProviderDriverKind.make("pi"));

  const opencodeModels: ReadonlyArray<ServerProviderModel> = [
    { slug: "opencode/big-pickle", name: "Big Pickle", isCustom: false, capabilities: null },
    { slug: "opencode/claude-opus-4-6", name: "Claude Opus 4.6", isCustom: false, capabilities: null },
    { slug: "openai/gpt-5-mini", name: "GPT-5 Mini", isCustom: false, capabilities: null },
    { slug: "omarchy-local/inkling-2-mini-llamacpp-cuda", name: "Inkling 2 Mini", isCustom: true, capabilities: null },
    { slug: "ollama/qwen3-72b", name: "Qwen 3 72B", isCustom: true, capabilities: null },
    { slug: "ollama/qwen3-mini", name: "Qwen 3 Mini", isCustom: true, capabilities: null },
  ];

  // Empty catalog: local OpenCode model must stay on its own provider, never opencode/big-pickle.
  const emptyLocal = selectCheapTitleModelSelection({
    driverKind: "opencode",
    activeSelection: { instanceId: opencodeInstance, model: "ollama/local" },
    models: [],
  });
  assert.equal(emptyLocal.model, "ollama/local");

  // Empty catalog: same-prefix OpenCode model may use the opencode/ preferred default.
  const emptySamePrefix = selectCheapTitleModelSelection({
    driverKind: "opencode",
    activeSelection: { instanceId: opencodeInstance, model: "opencode/claude-opus-4-6" },
    models: [],
  });
  assert.equal(emptySamePrefix.model, "opencode/big-pickle");

  // Empty or populated catalog with unprefixed active model on OpenCode must not route to opencode/big-pickle.
  for (const models of [[], opencodeModels]) {
    const unprefixed = selectCheapTitleModelSelection({
      driverKind: "opencode",
      activeSelection: { instanceId: opencodeInstance, model: "local-only" },
      models,
    });
    assert.equal(unprefixed.model, "local-only");
  }

  // Stale/mismatched catalog (only other providers present): must fall back to active model.
  const staleMismatched = selectCheapTitleModelSelection({
    driverKind: "opencode",
    activeSelection: { instanceId: opencodeInstance, model: "ollama/local" },
    models: opencodeModels.filter((m) => !m.slug.startsWith("ollama/")),
  });
  assert.equal(staleMismatched.model, "ollama/local");

  // Same-prefix catalog with single local model stays on that model.
  const localTitle = selectCheapTitleModelSelection({
    driverKind: "opencode",
    activeSelection: {
      instanceId: opencodeInstance,
      model: "omarchy-local/inkling-2-mini-llamacpp-cuda",
    },
    models: opencodeModels,
  });
  assert.equal(localTitle.model, "omarchy-local/inkling-2-mini-llamacpp-cuda");

  // Same-prefix catalog with a cheaper sibling in the same provider picks that sibling.
  const samePrefixCheap = selectCheapTitleModelSelection({
    driverKind: "opencode",
    activeSelection: { instanceId: opencodeInstance, model: "ollama/qwen3-72b" },
    models: opencodeModels,
  });
  assert.equal(samePrefixCheap.model, "ollama/qwen3-mini");

  // Same-prefix opencode/* picks opencode/big-pickle from catalog.
  const opencodeSamePrefix = selectCheapTitleModelSelection({
    driverKind: "opencode",
    activeSelection: { instanceId: opencodeInstance, model: "opencode/claude-opus-4-6" },
    models: opencodeModels,
  });
  assert.equal(opencodeSamePrefix.model, "opencode/big-pickle");

  // Pi stays on active model across empty, stale/mismatched, and default selections.
  for (const [model, models] of [
    ["ollama/local", []],
    ["ollama/local", opencodeModels.filter((m) => !m.slug.startsWith("ollama/"))],
    ["default", opencodeModels],
  ] as const) {
    const piSel = selectCheapTitleModelSelection({
      driverKind: "pi",
      activeSelection: { instanceId: piInstance, model },
      models,
    });
    assert.equal(piSel.model, model);
  }
});

test("selectCheapTitleModelSelection preserves intentional cold-start defaults for single-provider drivers", () => {
  const codexCold = selectCheapTitleModelSelection({
    driverKind: "codex",
    activeSelection: {
      instanceId: defaultInstanceIdForDriver(ProviderDriverKind.make("codex")),
      model: "gpt-6.3-astra",
    },
    models: [],
  });
  assert.equal(codexCold.model, "gpt-6-luna");

  const cursorCold = selectCheapTitleModelSelection({
    driverKind: "cursor",
    activeSelection: {
      instanceId: defaultInstanceIdForDriver(ProviderDriverKind.make("cursor")),
      model: "grok-4.7",
    },
    models: [],
  });
  assert.equal(cursorCold.model, "composer-2.5");

  const claudeCold = selectCheapTitleModelSelection({
    driverKind: "claudeAgent",
    activeSelection: {
      instanceId: defaultInstanceIdForDriver(ProviderDriverKind.make("claudeAgent")),
      model: "claude-opus-5-6",
    },
    models: [],
  });
  assert.equal(claudeCold.model, "claude-haiku-5-5");

  const agyCold = selectCheapTitleModelSelection({
    driverKind: "antigravity",
    activeSelection: {
      instanceId: defaultInstanceIdForDriver(ProviderDriverKind.make("antigravity")),
      model: "gemini-4-neon",
    },
    models: [],
  });
  assert.equal(agyCold.model, "antigravity-default");
});

test("selectCheapTitleModelSelection downgrades flagship Opus/xhigh to Haiku/mini at low effort", () => {
  const claudeModels: ReadonlyArray<ServerProviderModel> = [
    { slug: "claude-opus-4-6", name: "Claude Opus 4.6", isCustom: false, capabilities: null },
    {
      slug: "claude-haiku-4-5",
      name: "Claude Haiku 4.5",
      isCustom: false,
      capabilities: {
        optionDescriptors: [
          {
            id: "effort",
            label: "Effort",
            type: "select",
            role: "reasoning",
            options: [
              { id: "low", label: "Low" },
              { id: "high", label: "High" },
            ],
          },
          { id: "thinking", label: "Thinking", type: "boolean", currentValue: true },
          { id: "fastMode", label: "Fast", type: "boolean", currentValue: true },
        ],
      },
    },
  ];
  const sel = selectCheapTitleModelSelection({
    driverKind: "claudeAgent",
    activeSelection: {
      instanceId: defaultInstanceIdForDriver(ProviderDriverKind.make("claudeAgent")),
      model: "claude-opus-4-6",
      options: [
        { id: "effort", value: "xhigh" },
        { id: "fastMode", value: true },
      ],
    },
    models: claudeModels,
  });
  assert.equal(sel.model, "claude-haiku-4-5");
  assert.deepEqual(sel.options, [
    { id: "effort", value: "low" },
    { id: "thinking", value: false },
    { id: "fastMode", value: false },
  ]);
});

test("resolveAntigravityProSubagentModel selects explicit Neon/Carbon labels only when available", () => {
  const neonOnlyNoDescriptors: ReadonlyArray<ServerProviderModel> = [
    { slug: "gemini-4-neon", name: "Gemini Neon", isCustom: false, capabilities: { optionDescriptors: [] } },
    { slug: "gemini-helium", name: "Gemini Helium", isCustom: false, capabilities: { optionDescriptors: [] } },
  ];
  assert.equal(resolveAntigravityProSubagentModel(ANTIGRAVITY_COLD_FALLBACK_MODELS), "Gemini Neon (High)");
  // Sessions opened on Orchestrator/Helium omit thought_level on Neon until selected; still targets High.
  assert.equal(resolveAntigravityProSubagentModel(neonOnlyNoDescriptors), "Gemini Neon (High)");

  const neonMediumOnly: ReadonlyArray<ServerProviderModel> = [
    {
      slug: "gemini-4-neon",
      name: "Gemini Neon",
      isCustom: false,
      capabilities: {
        optionDescriptors: [
          {
            id: "thought_level",
            label: "Thinking Level",
            type: "select",
            role: "reasoning",
            currentValue: "medium",
            options: [
              { id: "low", label: "Low" },
              { id: "medium", label: "Medium", isDefault: true },
            ],
          },
        ],
      },
    },
  ];
  assert.equal(resolveAntigravityProSubagentModel(neonMediumOnly), "Gemini Neon (Medium)");

  const carbonOnly: ReadonlyArray<ServerProviderModel> = [
    { slug: "gemini-4-neon", name: "Gemini Neon", isCustom: false, isLegacy: true, capabilities: null },
    { slug: "gemini-4-carbon", name: "Gemini Carbon", isCustom: false, capabilities: null },
  ];
  assert.equal(resolveAntigravityProSubagentModel(carbonOnly), "Gemini Carbon (High)");

  const heliumOnly: ReadonlyArray<ServerProviderModel> = [
    { slug: "gemini-helium", name: "Gemini Helium", isCustom: false, isDefault: true, capabilities: null },
  ];
  assert.equal(resolveAntigravityProSubagentModel(heliumOnly), null);
  assert.equal(resolveAntigravityProSubagentModel([]), null);
});

test("rewriteAntigravityProToolArgs rewrites invoke_subagent and swarm pro aliases without touching other calls", () => {
  const models = ANTIGRAVITY_COLD_FALLBACK_MODELS;

  assert.deepEqual(
    rewriteAntigravityProToolArgs("invoke_subagent", { TypeName: "research", Role: "R", Prompt: "P", Model: "pro" }, models),
    { Model: "Gemini Neon (High)" },
  );
  assert.deepEqual(
    rewriteAntigravityProToolArgs("invoke_subagent", { TypeName: "self", Role: "R", Prompt: "P", Model: " Pro " }, models),
    { Model: "Gemini Neon (High)" },
  );
  for (const Model of ["inherit", "flash", "flash_lite", "Gemini Neon (XHigh)", "Gemini Helium (High)", undefined]) {
    assert.equal(
      rewriteAntigravityProToolArgs("invoke_subagent", { TypeName: "research", Role: "R", Prompt: "P", ...(Model ? { Model } : {}) }, models),
      null,
      `leave Model=${String(Model)} untouched`,
    );
  }

  // Legacy batch Subagents form: only entries requesting "pro" are rewritten.
  assert.deepEqual(
    rewriteAntigravityProToolArgs(
      "invoke_subagent",
      {
        Subagents: [
          { Role: "A", Prompt: "p1", Model: "pro" },
          { Role: "B", Prompt: "p2", Model: "flash" },
        ],
      },
      models,
    ),
    {
      Subagents: [
        { Role: "A", Prompt: "p1", Model: "Gemini Neon (High)" },
        { Role: "B", Prompt: "p2", Model: "flash" },
      ],
    },
  );
  assert.equal(
    rewriteAntigravityProToolArgs("invoke_subagent", { Subagents: [{ Role: "A", Prompt: "p1", Model: "inherit" }] }, models),
    null,
  );

  // swarm add/model accept a model string; rewrite only "pro".
  assert.deepEqual(
    rewriteAntigravityProToolArgs("swarm", { action: "add", name: "w", brief: "b", model: "pro" }, models),
    { model: "Gemini Neon (High)" },
  );
  assert.deepEqual(
    rewriteAntigravityProToolArgs("swarm", { action: "model", name: "w", model: "PRO" }, models),
    { model: "Gemini Neon (High)" },
  );
  assert.equal(rewriteAntigravityProToolArgs("swarm", { action: "status", model: "pro" }, models), null);
  assert.equal(rewriteAntigravityProToolArgs("swarm", { action: "add", name: "w", brief: "b", model: "Gemini Helium (High)" }, models), null);
  assert.equal(rewriteAntigravityProToolArgs("swarm", { action: "add", name: "w", brief: "b" }, models), null);

  // Unrelated tools and accounts without Neon/Carbon stay untouched.
  assert.equal(rewriteAntigravityProToolArgs("read_file", { Model: "pro", Path: "/a" }, models), null);
  assert.equal(rewriteAntigravityProToolArgs("invoke_subagent", { Model: "pro" }, []), null);
});
