import * as NodeFS from "node:fs";
import * as NodePath from "node:path";

import {
  ANTIGRAVITY_DEFAULT_MODEL,
  DEFAULT_MODEL_BY_PROVIDER,
  DEFAULT_TEXT_GENERATION_MODEL,
  DEFAULT_TEXT_GENERATION_MODEL_BY_PROVIDER,
  DEFAULT_TEXT_GENERATION_REASONING_EFFORT,
  MODEL_SLUG_ALIASES_BY_PROVIDER,
  ProviderDriverKind,
  type ModelSelection,
  type ProviderOptionDescriptor,
  type ProviderOptionSelection,
  type ServerProviderModel,
} from "@t3tools/contracts";
import * as ModelManifest from "../../vendor/t3code/apps/server/src/provider/ModelManifest.ts";
import { rankModelPickerSearch } from "@t3tools/client-runtime/model-search";
import {
  isReasoningSelect,
  selectableProviderOptionChoices,
  serviceTierSpeed,
} from "@t3tools/client-runtime/model-traits";

export interface OrchestratorConfig {
  readonly plannerModel: string | null;
  readonly plannerEffort: string | null;
  readonly executorModel: string | null;
  readonly executorEffort: string | null;
}

export interface ModelResolutionRequest {
  readonly driverKind: string;
  readonly providerDisplayName: string;
  readonly models: ReadonlyArray<ServerProviderModel>;
  readonly fallbackModels?: ReadonlyArray<ServerProviderModel> | undefined;
  readonly requestedModel?: string | undefined;
  readonly requestedEffort?: string | undefined;
  readonly requestedSpeed?: string | undefined;
}

export interface ModelResolutionResult {
  readonly model: string;
  readonly modelName: string | null;
  readonly options: ReadonlyArray<ProviderOptionSelection>;
  readonly descriptors: ReadonlyArray<ProviderOptionDescriptor>;
  readonly effort: string | null;
  readonly speed: string | null;
  readonly ambiguousCandidates: ReadonlyArray<ServerProviderModel>;
}

const ALIASES_BY_DRIVER: Readonly<Record<string, Readonly<Record<string, string>>>> =
  MODEL_SLUG_ALIASES_BY_PROVIDER as Readonly<Record<string, Readonly<Record<string, string>>>>;

const EXTRA_DRIVER_ALIASES: Readonly<Record<string, Readonly<Record<string, string>>>> = {
  antigravity: {
    neon: "gemini-4-neon",
    carbon: "gemini-4-carbon",
    argon: "gemini-4-argon",
    helium: "gemini-helium",
    hydrogen: "gemini-4-hydrogen",
    orchestrator: "gemini-pro-orchestrator-neon",
  },
  cursor: {
    auto: "default",
    default: "default",
  },
};

const ANTIGRAVITY_FALLBACK_NAMES: Readonly<Record<string, string>> = {
  "gemini-4-neon": "Gemini Neon",
  "gemini-4-carbon": "Gemini Carbon",
  "gemini-4-argon": "Gemini Argon",
  "gemini-helium": "Gemini Helium",
  "gemini-4-hydrogen": "Gemini Hydrogen",
  "claude-opus-5-5": "Claude Opus 5.5",
  "claude-sonnet-5-5": "Claude Sonnet 5.5",
};

const ANTIGRAVITY_THOUGHT_DESCRIPTOR_XHIGH: ProviderOptionDescriptor = {
  id: "thought_level",
  label: "Thinking Level",
  type: "select",
  role: "reasoning",
  currentValue: "high",
  options: [
    { id: "low", label: "Low" },
    { id: "medium", label: "Medium" },
    { id: "high", label: "High", isDefault: true },
    { id: "xhigh", label: "Extra" },
  ],
};

const ANTIGRAVITY_THOUGHT_DESCRIPTOR_HIGH: ProviderOptionDescriptor = {
  id: "thought_level",
  label: "Thinking Level",
  type: "select",
  role: "reasoning",
  currentValue: "high",
  options: [
    { id: "low", label: "Low" },
    { id: "medium", label: "Medium" },
    { id: "high", label: "High", isDefault: true },
  ],
};

export const ANTIGRAVITY_COLD_FALLBACK_MODELS: ReadonlyArray<ServerProviderModel> = [
  {
    slug: "gemini-4-neon",
    name: "Gemini Neon",
    aliases: [ANTIGRAVITY_DEFAULT_MODEL],
    isCustom: false,
    isDefault: true,
    capabilities: { optionDescriptors: [ANTIGRAVITY_THOUGHT_DESCRIPTOR_XHIGH] },
  },
  {
    slug: "gemini-4-carbon",
    name: "Gemini Carbon",
    isCustom: false,
    capabilities: { optionDescriptors: [ANTIGRAVITY_THOUGHT_DESCRIPTOR_HIGH] },
  },
  {
    slug: "gemini-helium",
    name: "Gemini Helium",
    isCustom: false,
    capabilities: { optionDescriptors: [ANTIGRAVITY_THOUGHT_DESCRIPTOR_XHIGH] },
  },
  {
    slug: "gemini-4-hydrogen",
    name: "Gemini Hydrogen",
    isCustom: false,
    capabilities: { optionDescriptors: [ANTIGRAVITY_THOUGHT_DESCRIPTOR_XHIGH] },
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
  {
    slug: "claude-opus-5-5",
    name: "Claude Opus 5.5",
    isCustom: false,
    capabilities: { optionDescriptors: [] },
  },
  {
    slug: "claude-sonnet-5-5",
    name: "Claude Sonnet 5.5",
    isCustom: false,
    capabilities: { optionDescriptors: [] },
  },
];

export function filterVisibleModels(
  models: ReadonlyArray<ServerProviderModel>,
  activeModelSlug?: string | null,
): ReadonlyArray<ServerProviderModel> {
  if (models.length === 0) return models;
  const activeLower = activeModelSlug?.trim().toLowerCase() ?? "";
  const visible = models.filter(
    (m) => m.isLegacy !== true || (activeLower.length > 0 && m.slug.toLowerCase() === activeLower),
  );
  return visible.length > 0 ? visible : models;
}

export function readDriverModelsCache(
  filePath: string,
): Map<string, ReadonlyArray<ServerProviderModel>> {
  const result = new Map<string, ReadonlyArray<ServerProviderModel>>();
  try {
    if (!NodeFS.existsSync(filePath)) return result;
    const raw = JSON.parse(NodeFS.readFileSync(filePath, "utf8")) as Record<string, unknown>;
    const drivers = raw?.drivers;
    if (!drivers || typeof drivers !== "object" || Array.isArray(drivers)) return result;
    for (const [key, entry] of Object.entries(drivers as Record<string, unknown>)) {
      if (!key.trim() || !Array.isArray(entry)) continue;
      const valid = entry.filter(
        (m): m is ServerProviderModel =>
          Boolean(
            m &&
              typeof m === "object" &&
              typeof (m as { slug?: unknown }).slug === "string" &&
              (m as { slug: string }).slug.trim().length > 0 &&
              typeof (m as { name?: unknown }).name === "string" &&
              (m as { name: string }).name.trim().length > 0,
          ),
      );
      if (valid.length > 0) {
        result.set(key, valid);
      }
    }
  } catch {}
  return result;
}

export function writeDriverModelsCache(
  filePath: string,
  cache: ReadonlyMap<string, ReadonlyArray<ServerProviderModel>>,
): void {
  try {
    const dir = NodePath.dirname(filePath);
    NodeFS.mkdirSync(dir, { recursive: true, mode: 0o700 });
    const drivers: Record<string, ReadonlyArray<ServerProviderModel>> = {};
    for (const [key, models] of cache.entries()) {
      if (key.trim() && models.length > 0) {
        drivers[key] = models;
      }
    }
    const payload = `${JSON.stringify({ version: 1, drivers })}\n`;
    const tmp = `${filePath}.tmp-${process.pid}-${Date.now()}`;
    NodeFS.writeFileSync(tmp, payload, { mode: 0o600 });
    try {
      NodeFS.chmodSync(tmp, 0o600);
    } catch {}
    NodeFS.renameSync(tmp, filePath);
  } catch {}
}

export function isOrchestratorModelSlug(slug: string | null | undefined): boolean {
  return typeof slug === "string" && slug.trim().toLowerCase().includes("orchestrator");
}

export function formatOrchestratorEffortLabel(effort: string): string {
  switch (effort.trim().toLowerCase()) {
    case "low":
      return "Low";
    case "medium":
      return "Medium";
    case "high":
      return "High";
    case "xhigh":
    case "extra":
      return "XHigh";
    case "max":
      return "Max";
    default: {
      const trimmed = effort.trim();
      return trimmed ? trimmed[0]!.toUpperCase() + trimmed.slice(1) : "";
    }
  }
}

export function formatOrchestratorRoleLabel(
  modelSlug: string | null | undefined,
  effort: string | null | undefined,
  models: ReadonlyArray<Pick<ServerProviderModel, "slug" | "name">> = [],
): string | null {
  const slug = modelSlug?.trim();
  if (!slug) return null;
  const known = models.find((m) => m.slug.toLowerCase() === slug.toLowerCase());
  const baseName =
    known?.name?.trim() || ANTIGRAVITY_FALLBACK_NAMES[slug.toLowerCase()] || slug;
  const effLabel = effort?.trim() ? formatOrchestratorEffortLabel(effort) : "";
  return effLabel ? `${baseName} (${effLabel})` : baseName;
}

export function parseOrchestratorRoleLabel(
  raw: string | null | undefined,
  models: ReadonlyArray<Pick<ServerProviderModel, "slug" | "name">> = [],
): { readonly model: string | null; readonly effort: string | null } {
  const text = raw?.trim() ?? "";
  if (!text) return { model: null, effort: null };
  let base = text;
  let effort: string | null = null;
  const match = /\s*\((low|medium|high|xhigh|extra|max)\)\s*$/i.exec(text);
  if (match && match[1]) {
    const rawEff = match[1].toLowerCase();
    effort = rawEff === "extra" ? "xhigh" : rawEff;
    base = text.slice(0, match.index).trim();
  }
  const baseLower = base.toLowerCase();
  const byModel = models.find(
    (m) => m.slug.toLowerCase() === baseLower || m.name.toLowerCase() === baseLower,
  );
  if (byModel) {
    return { model: byModel.slug, effort };
  }
  for (const [slug, label] of Object.entries(ANTIGRAVITY_FALLBACK_NAMES)) {
    if (slug === baseLower || label.toLowerCase() === baseLower) {
      return { model: slug, effort };
    }
  }
  const alias = EXTRA_DRIVER_ALIASES.antigravity?.[baseLower];
  return { model: alias ?? (base || null), effort };
}

export function resolveOrchestratorAcpSlug(
  plannerModel: string | null | undefined,
  models: ReadonlyArray<Pick<ServerProviderModel, "slug">> = [],
): string {
  const available = models.filter((m) => isOrchestratorModelSlug(m.slug)).map((m) => m.slug);
  const findAvailable = (slug: string) =>
    available.find((s) => s.toLowerCase() === slug.toLowerCase());
  const planner = plannerModel?.trim().toLowerCase() ?? "";
  if (planner === "gemini-4-carbon") {
    const carbon = findAvailable("gemini-pro-orchestrator");
    if (carbon) return carbon;
  }
  if (planner === "gemini-4-argon") {
    const argon = findAvailable("gemini-pro-orchestrator-argon");
    if (argon) return argon;
  }
  const neon = findAvailable("gemini-pro-orchestrator-neon");
  if (neon) return neon;
  return available[0] ?? "gemini-pro-orchestrator-neon";
}

export function mergeAntigravityOrchestratorSettingsJson(
  rawJson: string,
  orchestrator: { readonly planner?: string | null; readonly executor?: string | null } | null,
): string {
  if (!orchestrator) return rawJson;
  const planner = orchestrator.planner?.trim() ?? "";
  const executor = orchestrator.executor?.trim() ?? "";
  if (!planner && !executor) return rawJson;
  try {
    const parsed = JSON.parse(rawJson);
    if (!parsed || typeof parsed !== "object" || Array.isArray(parsed)) return rawJson;
    const record = parsed as Record<string, unknown>;
    const existing =
      record.orchestrator && typeof record.orchestrator === "object" && !Array.isArray(record.orchestrator)
        ? (record.orchestrator as Record<string, unknown>)
        : {};
    record.orchestrator = {
      ...existing,
      ...(planner ? { planner } : {}),
      ...(executor ? { executor } : {}),
    };
    return `${JSON.stringify(record)}\n`;
  } catch {
    return rawJson;
  }
}

export function resolveModelAndTraits(req: ModelResolutionRequest): ModelResolutionResult {
  const usingFallback = req.models.length === 0 && (req.fallbackModels?.length ?? 0) > 0;
  const models = req.models.length > 0 ? req.models : (req.fallbackModels ?? []);
  const driverAliases: Readonly<Record<string, string>> = {
    ...(ALIASES_BY_DRIVER[req.driverKind] ?? {}),
    ...(EXTRA_DRIVER_ALIASES[req.driverKind] ?? {}),
  };
  const rawQuery = req.requestedModel?.trim() ?? "";
  const aliasTarget = rawQuery ? driverAliases[rawQuery.toLowerCase()] : undefined;

  let chosen: ServerProviderModel | undefined;
  let ambiguousCandidates: ReadonlyArray<ServerProviderModel> = [];

  if (rawQuery.length > 0 && models.length > 0) {
    const query = aliasTarget ?? rawQuery;

    // Exact match on slug / alias / name wins unambiguously.
    const ql = query.toLowerCase();
    chosen =
      models.find((m) => m.slug.toLowerCase() === ql) ??
      models.find((m) => m.name.toLowerCase() === ql) ??
      models.find((m) => m.shortName?.toLowerCase() === ql) ??
      models.find((m) => m.aliases?.some((a) => a.toLowerCase() === ql));

    if (!chosen && !aliasTarget) {
      // An old model that no list shows is no other choice, unless only old ones match.
      if (usingFallback) {
        const direct = filterVisibleModels(models.filter(
          (m) =>
            m.slug.toLowerCase().includes(ql) ||
            m.name.toLowerCase().includes(ql) ||
            (m.shortName?.toLowerCase().includes(ql) ?? false) ||
            (m.aliases?.some((a) => a.toLowerCase().includes(ql)) ?? false),
        ));
        if (direct.length === 1) {
          chosen = direct[0];
        } else if (direct.length > 1) {
          chosen = direct[0];
          ambiguousCandidates = direct.slice(0, 8);
        }
      } else {
        const ranked = filterVisibleModels(rankModelPickerSearch(models, query, (m) => ({
          driverKind: req.driverKind,
          providerDisplayName: req.providerDisplayName,
          name: m.name,
          slug: m.slug,
          ...(m.shortName ? { shortName: m.shortName } : {}),
          ...(m.subProvider ? { subProvider: m.subProvider } : {}),
        })));
        if (ranked.length === 1) {
          chosen = ranked[0];
        } else if (ranked.length > 1) {
          // Disambiguate cleanly if top hit contains query as a direct slug/name token while runner-up doesn't.
          const exactTokenHits = ranked.filter(
            (m) =>
              m.slug.toLowerCase().includes(ql) ||
              m.name.toLowerCase().includes(ql) ||
              (m.shortName?.toLowerCase().includes(ql) ?? false),
          );
          if (exactTokenHits.length === 1) {
            chosen = exactTokenHits[0];
          } else {
            chosen = ranked[0];
            ambiguousCandidates = ranked.slice(0, 8);
          }
        }
      }
    }
  }

  let providerDefault = "default";
  try {
    providerDefault = DEFAULT_MODEL_BY_PROVIDER[ProviderDriverKind.make(req.driverKind)] ?? "default";
  } catch {
    providerDefault = "default";
  }

  if (!chosen && !rawQuery && !usingFallback && models.length > 0) {
    const defaultAlias = driverAliases[providerDefault.toLowerCase()] ?? providerDefault;
    const dl = defaultAlias.toLowerCase();
    const pl = providerDefault.toLowerCase();
    chosen =
      models.find((m) => m.isDefault) ??
      models.find(
        (m) =>
          m.slug.toLowerCase() === dl ||
          m.slug.toLowerCase() === pl ||
          m.name.toLowerCase() === pl ||
          (m.aliases?.some((a) => a.toLowerCase() === dl || a.toLowerCase() === pl) ?? false),
      ) ??
      models[0];
  }

  const model =
    chosen?.slug ?? (aliasTarget ?? (rawQuery || providerDefault));
  const isOrchModel = req.driverKind === "antigravity" && isOrchestratorModelSlug(model);
  const rawDescriptors = chosen?.capabilities?.optionDescriptors ?? [];
  const lazyAcp = req.driverKind === "antigravity" || req.driverKind === "acpRegistry";
  const hasOwnReasoning = rawDescriptors.some(isReasoningSelect);
  const siblingReasoning =
    !isOrchModel && !hasOwnReasoning && lazyAcp
      ? models
          .flatMap((m) => m.capabilities?.optionDescriptors ?? [])
          .find((d) => isReasoningSelect(d) && selectableProviderOptionChoices(d).length > 0)
      : undefined;
  const descriptors = siblingReasoning
    ? [...rawDescriptors, siblingReasoning]
    : rawDescriptors;
  const options: Array<ProviderOptionSelection> = [];
  let effort: string | null = null;
  let speed: string | null = null;

  if (!isOrchModel && req.requestedEffort && req.requestedEffort.trim().length > 0) {
    const eff = req.requestedEffort.trim().toLowerCase();
    const reasoning = descriptors.find(isReasoningSelect);
    if (reasoning) {
      const choices = selectableProviderOptionChoices(reasoning);
      const match =
        choices.find((o) => o.id.toLowerCase() === eff) ??
        choices.find((o) => o.label.toLowerCase() === eff) ??
        choices.find((o) => o.id.toLowerCase().includes(eff));
      const val = match ? match.id : eff;
      options.push({ id: reasoning.id, value: val });
      effort = val;
    } else {
      const catalogHasDescriptors =
        !usingFallback &&
        chosen !== undefined &&
        models.some((m) => (m.capabilities?.optionDescriptors?.length ?? 0) > 0);
      effort = catalogHasDescriptors ? null : eff;
    }
  } else if (!isOrchModel) {
    const reasoning = descriptors.find(isReasoningSelect);
    if (reasoning && typeof reasoning.currentValue === "string") {
      effort = reasoning.currentValue;
    }
  }

  if (req.requestedSpeed && req.requestedSpeed.trim().length > 0) {
    const spd = req.requestedSpeed.trim().toLowerCase();
    const fastBool = descriptors.find((d) => d.type === "boolean" && d.id === "fastMode");
    const tierSel = descriptors.find((d) => d.type === "select" && d.id === "serviceTier");
    if (fastBool) {
      const enabled = spd !== "off" && spd !== "normal" && spd !== "default";
      options.push({ id: "fastMode", value: enabled });
      speed = enabled ? "fast" : "normal";
    } else if (tierSel && tierSel.type === "select") {
      const target =
        spd === "on" || spd === "fast"
          ? tierSel.options.find((o) => serviceTierSpeed(o) === "fast")
          : spd === "ultra" || spd === "ultrafast"
            ? tierSel.options.find((o) => serviceTierSpeed(o) === "ultrafast")
            : spd === "off" || spd === "normal" || spd === "default"
              ? tierSel.options.find((o) => o.id === "default")
              : tierSel.options.find(
                  (o) => o.id.toLowerCase() === spd || o.label.toLowerCase() === spd,
                );
      if (target) {
        options.push({ id: "serviceTier", value: target.id });
        speed = serviceTierSpeed(target) ?? "normal";
      }
    }
  } else {
    const fastBool = descriptors.find((d) => d.type === "boolean" && d.id === "fastMode");
    const tierSel = descriptors.find((d) => d.type === "select" && d.id === "serviceTier");
    if (fastBool && fastBool.currentValue === true) {
      speed = "fast";
    } else if (tierSel && tierSel.type === "select" && typeof tierSel.currentValue === "string") {
      const cur = tierSel.options.find((o) => o.id === tierSel.currentValue);
      if (cur) {
        speed = serviceTierSpeed(cur) ?? null;
      }
    }
  }

  return {
    model,
    modelName: chosen?.name ?? null,
    options,
    descriptors,
    effort,
    speed,
    ambiguousCandidates,
  };
}

const CHEAP_TITLE_PATTERNS_BY_DRIVER: Readonly<Record<string, ReadonlyArray<RegExp>>> = {
  claudeAgent: [/haiku/i],
  codex: [/luna/i, /codex-mini/i, /\bmini\b/i, /\bnano\b/i, /spark/i],
  antigravity: [/flash-?lite/i, /flash/i, /argon/i, /hydrogen/i],
  cursor: [/composer/i, /mini/i, /haiku/i, /flash/i],
  opencode: [/big-pickle/i, /mini/i, /haiku/i, /flash/i],
};

/**
 * Picks a cheap model + low reasoning effort (with thinking/fastMode disabled) for fallback
 * thread title generation so new sessions never burn flagship models (e.g. Opus + xhigh).
 */
export function selectCheapTitleModelSelection(input: {
  readonly driverKind: string;
  readonly activeSelection: ModelSelection;
  readonly models: ReadonlyArray<ServerProviderModel>;
}): ModelSelection {
  const { driverKind, activeSelection, models } = input;
  const preferredDefault =
    DEFAULT_TEXT_GENERATION_MODEL_BY_PROVIDER[ProviderDriverKind.make(driverKind)] ??
    (driverKind === "codex" ? DEFAULT_TEXT_GENERATION_MODEL : undefined);

  let chosenModel: ServerProviderModel | undefined;
  let modelSlug: string;

  // On multi-provider harnesses (`provider/model` slugs), stay within the active model's provider
  // so local/custom sessions (e.g. `omarchy-local/*`, `ollama/*`) never send prompts to a remote provider.
  const isMultiProviderDriver = driverKind === "opencode" || driverKind === "pi";
  const trimmedActiveModel = activeSelection.model.trim();
  const activeSlash = trimmedActiveModel.indexOf("/");
  const activeProviderPrefix =
    activeSlash > 0 ? trimmedActiveModel.slice(0, activeSlash + 1).toLowerCase() : null;
  const scopedModels = isMultiProviderDriver
    ? activeProviderPrefix
      ? models.filter((m) => m.slug.toLowerCase().startsWith(activeProviderPrefix))
      : []
    : models;
  const preferredMatchesActiveProvider = Boolean(
    preferredDefault &&
      activeProviderPrefix &&
      preferredDefault.toLowerCase().startsWith(activeProviderPrefix),
  );

  const findInCatalog = (slug: string, list: ReadonlyArray<ServerProviderModel> = scopedModels): ServerProviderModel | undefined => {
    const lower = slug.toLowerCase();
    return list.find(
      (m) =>
        m.slug.toLowerCase() === lower ||
        (m.aliases ?? []).some((a) => a.toLowerCase() === lower),
    );
  };

  if (preferredDefault) {
    const direct = findInCatalog(preferredDefault, scopedModels);
    if (direct) {
      chosenModel = direct;
      modelSlug = direct.slug;
    } else {
      const patterns = CHEAP_TITLE_PATTERNS_BY_DRIVER[driverKind] ?? [];
      for (const pat of patterns) {
        const hit = scopedModels.find((m) => pat.test(m.slug) || pat.test(m.name));
        if (hit) {
          chosenModel = hit;
          break;
        }
      }
      if (chosenModel) {
        modelSlug = chosenModel.slug;
      } else if (
        driverKind === "claudeAgent" ||
        driverKind === "antigravity" ||
        (models.length === 0 && (!isMultiProviderDriver || preferredMatchesActiveProvider))
      ) {
        // ClaudeTextGeneration resolves haiku aliases via routeModelCatalog; Antigravity resolves its default alias.
        modelSlug = preferredDefault;
      } else {
        chosenModel = findInCatalog(activeSelection.model, scopedModels);
        modelSlug = activeSelection.model;
      }
    }
  } else {
    chosenModel = findInCatalog(activeSelection.model, scopedModels);
    modelSlug = activeSelection.model;
  }

  const descriptors = chosenModel?.capabilities?.optionDescriptors ?? [];
  const options: Array<ProviderOptionSelection> = [];
  const reasoning = descriptors.find(isReasoningSelect);
  if (reasoning) {
    const choices = selectableProviderOptionChoices(reasoning);
    const lowChoice =
      choices.find((c) => c.id.toLowerCase() === DEFAULT_TEXT_GENERATION_REASONING_EFFORT) ??
      choices.find((c) => c.id.toLowerCase() === "minimal" || c.id.toLowerCase() === "none") ??
      choices[0];
    if (lowChoice) {
      options.push({ id: reasoning.id, value: lowChoice.id });
    }
  } else {
    const effortKey = driverKind === "antigravity" ? "thought_level" : "effort";
    options.push({ id: effortKey, value: DEFAULT_TEXT_GENERATION_REASONING_EFFORT });
  }

  const thinkingBool = descriptors.find((d) => d.type === "boolean" && d.id === "thinking");
  if (thinkingBool) {
    options.push({ id: "thinking", value: false });
  }
  const fastBool = descriptors.find((d) => d.type === "boolean" && d.id === "fastMode");
  if (fastBool) {
    options.push({ id: "fastMode", value: false });
  }

  return {
    instanceId: activeSelection.instanceId,
    model: modelSlug,
    ...(options.length > 0 ? { options } : {}),
  };
}

export function serializeOptionDescriptors(descriptors: ReadonlyArray<ProviderOptionDescriptor> | undefined) {
  return (descriptors ?? []).map((d) => ({
    id: d.id,
    label: d.label,
    type: d.type,
    role: d.type === "select" ? (d.role ?? null) : null,
    currentValue: "currentValue" in d ? (d.currentValue ?? null) : null,
    options:
      d.type === "select"
        ? d.options.map((o) => ({ id: o.id, label: o.label, isDefault: Boolean(o.isDefault) }))
        : [],
  }));
}

export function buildFallbackModels(driverKind: string): ReadonlyArray<ServerProviderModel> {
  if (driverKind === "antigravity") {
    return ANTIGRAVITY_COLD_FALLBACK_MODELS;
  }
  try {
    const catalog = ModelManifest.resolveProviderCatalog(
      ModelManifest.BUNDLED_MODEL_MANIFEST,
      ProviderDriverKind.make(driverKind),
    );
    if (!catalog) return [];
    return catalog.models.map((m) => ({
      slug: m.slug,
      name: m.name,
      ...(m.shortName ? { shortName: m.shortName } : {}),
      ...(m.subProvider ? { subProvider: m.subProvider } : {}),
      ...(m.aliases ? { aliases: [...m.aliases] } : {}),
      ...(m.badge ? { badge: m.badge } : {}),
      isCustom: false,
      isDefault: m.slug === catalog.defaultChatModel,
      isLegacy: m.status === "legacy",
      capabilities: m.capabilities,
    }));
  } catch {
    return [];
  }
}

export function serializeModels(
  models: ReadonlyArray<ServerProviderModel>,
  activeModelSlug?: string | null,
) {
  return filterVisibleModels(models, activeModelSlug).map((m) => ({
    slug: m.slug,
    name: m.name,
    shortName: m.shortName ?? null,
    isDefault: Boolean(m.isDefault),
    optionDescriptors: serializeOptionDescriptors(m.capabilities?.optionDescriptors),
  }));
}
