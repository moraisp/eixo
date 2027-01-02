// The sessions and their harnesses, driven through the internals of upstream in vendor/t3code.
import * as NodeCrypto from "node:crypto";
import * as NodeFS from "node:fs";
import * as NodeOS from "node:os";
import * as NodePath from "node:path";
import { setTimeout as sleep } from "node:timers/promises";

import {
  CheckpointId,
  DEFAULT_PROVIDER_INTERACTION_MODE,
  MessageId,
  NodeId,
  ProviderDriverKind,
  ProviderInstanceId,
  ProviderSessionId,
  RunAttemptId,
  RunId,
  RuntimeRequestId,
  ProviderTurnId,
  ThreadId,
  defaultInstanceIdForDriver,
  type ChatAttachment,
  type ModelSelection,
  type OrchestrationV2AppThread,
  type OrchestrationV2ProviderThread,
  type OrchestrationV2RuntimeRequest,
  type OrchestrationV2TurnItem,
  type ProviderApprovalDecision,
  type ProviderInteractionMode,
  type ProviderUserInputAnswers,
  type ResolvedMcpServer,
  type RuntimeMode,
  type ServerProvider,
  type ServerProviderModel,
  type ServerProviderUsageLimits,
} from "@t3tools/contracts";
import * as McpProviderSessions from "@t3tools/provider-core/server/McpProviderSessions";
import * as ProviderAdapter from "@t3tools/provider-core/server/ProviderAdapter";
import * as ProviderContinuationRequests from "@t3tools/provider-core/server/ProviderContinuationRequests";
import type { AnyProviderDriver, ProviderInstance } from "@t3tools/provider-core/server/driver";
import { AgentScope } from "@t3tools/shared/AgentScope";
import { terminalOutputResumeText } from "@t3tools/shared/terminalOutput";
import * as Cause from "effect/Cause";
import * as Effect from "effect/Effect";
import * as Redacted from "effect/Redacted";
import * as Exit from "effect/Exit";
import * as Fiber from "effect/Fiber";
import * as Layer from "effect/Layer";
import * as ManagedRuntime from "effect/ManagedRuntime";
import * as Option from "effect/Option";
import * as Scope from "effect/Scope";
import * as Stream from "effect/Stream";

import * as ServerEnvironment from "../../vendor/t3code/apps/server/src/environment/ServerEnvironment.ts";
import * as AgentMcpServers from "../../vendor/t3code/apps/server/src/mcp/AgentMcpServers.ts";
import { make as makeMcpToolExposure } from "../../vendor/t3code/apps/server/src/mcp/McpToolExposure.ts";
import type * as ClaudeAdapterSupport from "../../vendor/t3code/apps/server/src/orchestration-v2/Adapters/ClaudeAdapterSupport.ts";
import { makeProviderTextDeltaCoalescer, type ProviderTextDeltaCoalescer } from "../../vendor/t3code/apps/server/src/orchestration-v2/Adapters/ProviderTextDeltaCoalescer.ts";
import { readMessageMediaSizes, readViewedImageSize } from "../../vendor/t3code/apps/server/src/assets/MessageMediaSizes.ts";
import { resolveAntigravityInstanceDirectories } from "../../vendor/t3code/apps/server/src/provider/antigravityAuthSupport.ts";
import * as ServerSettings from "../../vendor/t3code/apps/server/src/serverSettings.ts";
import { BUILT_IN_DRIVERS } from "../../vendor/t3code/apps/server/src/provider/builtInDrivers.ts";
import { CODEX_ADDITIONAL_CONTEXT_VALUE_MAX_BYTES } from "../../vendor/t3code/apps/server/src/provider/CodexDeveloperInstructions.ts";
import { priceUsageWithCacheSavings } from "../../vendor/t3code/apps/server/src/usage/usagePricing.ts";
import { readStoredCursorApiKey } from "../../vendor/t3code/packages/provider-cursor/src/server/credentialStore.ts";
import {
  clearCursorDashboardTokenCache,
  fetchCursorDashboardUsage,
  type CursorDashboardUsageResult,
} from "./cursorUsage.ts";
import {
  buildFallbackModels,
  readDriverModelsCache,
  resolveModelAndTraits,
  rewriteAntigravityProToolArgs,
  selectCheapTitleModelSelection,
  serializeModels,
  serializeOptionDescriptors,
  writeDriverModelsCache,
} from "./modelResolver.ts";
import { harnessCommands, harnessCommandText, rankSlashCommands } from "./slashRouter.ts";
import {
  LazyMcpClient,
  MAX_MCP_TOOL_CALL_RESULT_BYTES,
  MAX_PROXY_SCHEMA_BYTES,
  budgetToolSearchResults,
  compactAdvertisedJsonSchema,
  listMergedSkills,
  mergeMcpServers,
  readCachedMcpTools,
  resolveDisabledSkillSets,
  resolveDisabledSkills,
  resolveSkillInvocationPrompt,
  saveTuiMcpOverride,
  toggleTuiDisabledSkill,
  truncateMcpToolCallResult,
  writeCachedMcpTools,
  type McpServerRecord,
  type SearchableTool,
} from "./skillsMcpBridge.ts";
import {
  autoDedupDuplicateSkills,
  checkManagedSkillUpdates,
  dedupAllManagedSkills,
  dedupManagedSkill,
  deleteManagedSkill,
  discoverManagedSkills,
  updateManagedSkill,
  type SkillManagerOptions,
  type SkillUpdateCheckResult,
} from "./skillManager.ts";
import { SkillUsageCache } from "./skillUsage.ts";
import {
  SHOW_MEDIA_TOOL_DEFINITION,
  maybePruneNativeMediaTempDir,
  prepareNativeMedia,
  type ShowMediaInput,
} from "./mediaEngine.ts";
import { isLeanMediaPath, leanAttachments, leanRead } from "./agentMedia.ts";
import { endCommand, findAgyCommand, isRunning, type CommandProcess } from "./agyCommands.ts";
import {
  MAX_BG_LOG_TAIL_BYTES,
  type BackgroundTaskSnapshot,
  backgroundTasksEqual,
  buildBackgroundTaskSnapshots,
  countPendingBackgroundTasks,
  type DetachedCommand,
  detachedCommandOf,
  detectBackgroundCommandTask,
  endedWithoutExitCode,
  isAntigravityTaskOver,
  pruneStaleFilesInDir,
  readTailUtf8,
  resolveAntigravityTaskLogPath,
  sanitizeBgLogToken,
} from "./backgroundTasks.ts";
import { writeFileAtomic } from "./atomicFile.ts";
import { setBoundedMap } from "./boundedMap.ts";
import { SessionFileRollbackStore, claudeEditPathsFromToolInput } from "./fileRollback.ts";
import { ItemDetails } from "./itemDetails.ts";
import {
  DEFAULT_CONTEXT_WINDOW,
  dropTranscriptSummaryTurns,
  fitHandoff,
  formatMessages,
  handoffLimit,
  introduceHandoff,
  promptHandoffLimit,
  pushTranscriptEntry,
  summaryPrompt,
  wrapHandoffPrompt,
} from "./handoff.ts";
import { type SubagentLiveRecord } from "./subagentTranscript.ts";
import {
  type TodoStepSnapshot,
  buildTaskListSyncNote,
  hasUnfinishedTodoSteps,
  pauseActiveTodoSteps,
  shouldAutoClearCompletedTodosOnUserTurn,
  todosEqual,
} from "./todoSync.ts";
import {
  NO_RULES,
  RuleManager,
  codexRuleEntries,
  piRulesArgs,
  ruleChannel,
  type RuleSession,
  type SessionRules,
} from "./ruleManager.ts";
import {
  PendingClientCalls,
  parseClientTools,
  parseSessionEnvironment,
  type ClientToolDefinition,
  type ClientToolResult,
} from "./clientTools.ts";
import {
  buildClaudeFlagSettings,
  claudeAutoCompactWindowTokens,
  compactionModeForDriver,
  isNativeBackgroundCompactionDriver,
  resolveOpenCodeBackgroundCompaction,
  toServerIdleCompaction,
  type ClaudeNativeSettingsInput,
  type CodexNativeCompactionInput,
  type HarnessCompactionMode,
} from "./harnessConfig.ts";
import { customizeSkillDir, openCodeConfigDir, syncAntigravitySkill } from "./customizeSkill.ts";
import { type HookAnswer, installAntigravityHook } from "./permissionHook.ts";
import {
  RUN_WITH_SECRET_TOOL,
  type SecretRequest,
  SecretTickets,
  askSecretHook,
  askerOf,
  installSecretHelpers,
  isOpenQuestion,
  parseSecretCommand,
  processChain,
  runWithSecret,
  secretEnvironment,
  secretRequestFor,
  startPolkitAgent,
} from "./secrets.ts";
import {
  type Grant,
  type HarnessPolicy,
  type PermissionMode,
  type ToolAction,
  agyAction,
  cursorAction,
  decideAction,
  decideRequest,
  grantFor,
  MODE_LABELS,
  harnessPolicy,
  isApprovalKind,
  optionsFor,
  isInside,
  ownToolAskedFor,
  isSafetyCheckReason,
  permissionModeNote,
  permissionModeOf,
  toolAction,
} from "./permissionPolicy.ts";
import { ASK_USER_TOOL, type UserAnswer, UserRequests, answersText, parseQuestions } from "./userRequests.ts";

export { makeMcpToolExposure };
import { leanLaunch, parseToolset, type LeanLaunch } from "./leanHarness.ts";
import {
  computeHarnessIdleTimeoutMs,
  defaultInstanceEnvForDriver,
  discoverCursorApiKeyFromEnvFiles,
  driverToOscApp,
  hasLocalDriverCandidate,
  isConfiguredDriverSnapshot,
  normalizeDriverArg,
  normalizeIdleCompactionMode,
  readTuiSettingsJson,
  resolveIdleCompactionMode,
  type TuiIdleCompactionMode,
  type TuiPaths,
} from "./tuiProviderHost.ts";
import {
  RESUME_FALLBACK_PROMPT,
  decideAutoRecovery,
  executeTurnResumeWithFallback,
  isAntigravityNetworkIssueBanner,
  pendingRecoveryCancellationReason,
  resolveTurnRecoveryConfig,
  type ResumeExecutionMode,
  type TurnFailureInfo,
  type TurnRecoveryConfigOverrides,
} from "./turnRecovery.ts";
import {
  actionKindToGroupBucket,
  computeRetainedAssistantIds,
  countKeptProviderTurns,
  formatToolBucketCounts,
  listWorkspaceFiles,
  normalizeSessionTitle,
  normalizeTokenUsage,
  normalizeToolSummary,
  resolveNativeSessionTitle,
  sliceTranscriptSummaryToTurns,
  thoughtSummaryLine,
  toTurnFoldEntry,
  type SessionTitleSource,
  type TokenUsageInput,
} from "./presenter.ts";

import { seedAntigravityCredentials, seedCursorCredentialsIfNeeded } from "./credentials.ts";
import { CommandOutput } from "./commandOutput.ts";
import { inspectCursorCompactionRun, type CursorCompactionInspector } from "./cursorCompaction.ts";
import { buildHostLayer } from "./hostLayer.ts";
import { McpEndpoint } from "./mcpEndpoint.ts";
import {
  contextShrank,
  hasSpoken,
  knownConversation,
  knownUiTurns,
  type ActiveRuntimeEntry,
  type PushEvent,
  type ReadySession,
  type ToolText,
  type TuiSession,
} from "./session.ts";
import { SubagentTracker } from "./subagentTracker.ts";
import {
  LastKnownLimits,
  SAFE_BUILTIN_USAGE_DRIVERS,
  computeQuotaPill,
  effectiveLimitsWithCursorFallback,
  emptySessionUsage,
  loadPricingTable,
  serializeUsagePayload,
  type SessionUsageTotals,
} from "./usage.ts";

export interface DaemonStats {
  readonly pid: number;
  readonly uptimeMs: number;
  readonly socketPath: string;
  readonly activeSessions: number;
  readonly warmHarnesses: number;
  readonly reapedSessions: number;
  readonly cgroupMemoryBytes: number | null;
  readonly loadedDrivers: ReadonlyArray<string>;
}

interface TurnStartResult {
  readonly runId: RunId | null;
  readonly messageId: MessageId | null;
  readonly resumedFromReap: boolean;
  readonly interrupted?: boolean;
}

const ABORTED_START: TurnStartResult = { runId: null, messageId: null, resumedFromReap: false, interrupted: true };

interface AdvertisedMcpTool {
  readonly name: string;
  readonly description: string;
  readonly inputSchema: unknown;
  readonly annotations?: unknown;
  readonly _meta?: unknown;
}

const STOPPED_WHILE_OPENING = "The harness was stopped while it was opening.";

/** How long a request waits for the event that says what it is about. */
const REQUEST_DETAIL_WAIT_MS = 250;
const PLAN_REFUSAL = "Plan mode is read-only. Do not edit files now; put the change in your plan.";
const PLAN_SECRET_REFUSAL = "Plan mode is read-only, so this did not run. Put the command in your plan.";
const DEFAULT_SECRET_HOOK_TIMEOUT_MS = 120_000;
const SAFETY_REFUSAL = "The user's settings refuse actions that need a safety check. Do not work around it.";
const MAX_STEER_TEXTS = 32;
/** How long the harness may take to summarize one part of a conversation that does not fit. */
const ASIDE_TIMEOUT_MS = 5 * 60_000;
const MAX_PENDING_REQUESTS = 256;
/** A copy is prepared from this part of the compaction point on, so it is ready when the point is reached. */
const PREPARE_COMPACTION_RATIO = 0.75;
/** How much of the compaction point the context has to grow before a compaction that did not help is repeated. */
const REPEAT_COMPACTION_GROWTH = 0.25;
const MAX_TURN_ITEMS = 512;
const MCP_TOOL_CACHE_TTL_MS = 60_000;
/** One frame of a screen. Upstream has gathered the text of Claude and Codex for 50 ms before. */
const TEXT_COALESCE_MS = 16;
const NETWORK_POLL_MS = 10_000;
const BG_USAGE_REFRESH_MIN_MS = 60_000;
const LIVE_MODEL_REFRESH_TTL_MS = 5 * 60_000;
const AGY_BG_LOG_PROBE_THROTTLE_MS = 1_500;
const DETACHED_WATCH_MS = 2_000;
/** How long after a command was stopped a turn may still be about its end. */
const STOPPED_COMMAND_WAKE_MS = 10_000;
const SILENT_WAKE_MS = 1_000;
const DRIVER_STATUS_CACHE_TTL_MS = 60_000;
const DRIVER_PROBE_TIMEOUT_MS = 6_000;
const UNLOAD_THREAD_TIMEOUT_MS = 10_000;
/** Nobody waits for the title, and a helper that starts cold can take a while. */
const TITLE_TIMEOUT_MS = 25_000;
/** How long a prompt waits for a harness that has ended its turn, but is not done with the stop. */
const STOP_SETTLE_MS = 5_000;
/** How old may be what a harness said about itself for a session to open with it. */
const SNAPSHOT_MAX_AGE_MS = 10 * 60_000;

interface CachedDriverStatus {
  readonly installed: boolean;
  readonly configured: boolean;
  readonly status: string;
  readonly authStatus: string;
  readonly checkedAt: number;
}

/** From asking for everything to asking for nothing. */
const RUNTIME_MODES_BY_POWER: ReadonlyArray<RuntimeMode> = ["approval-required", "auto-accept-edits", "auto", "full-access"];

/** The strongest mode a harness has that allows no more than `wanted`, or else its most careful one. */
export function nearestRuntimeMode(wanted: RuntimeMode, supported: ReadonlyArray<RuntimeMode>): RuntimeMode {
  const allowed = RUNTIME_MODES_BY_POWER.slice(0, RUNTIME_MODES_BY_POWER.indexOf(wanted) + 1);
  return (
    allowed.findLast((mode) => supported.includes(mode)) ??
    RUNTIME_MODES_BY_POWER.find((mode) => supported.includes(mode)) ??
    wanted
  );
}

/** The runtime modes that a harness says it has. Empty if it does not say. */
function supportedModes(snapshot: object): ReadonlyArray<RuntimeMode> {
  const modes = (snapshot as { supportedRuntimeModes?: unknown }).supportedRuntimeModes;
  return Array.isArray(modes) ? modes : [];
}

function networkFingerprint(): string {
  const ifaces = NodeOS.networkInterfaces();
  const entries: Array<string> = [];
  for (const [name, addrs] of Object.entries(ifaces)) {
    if (!addrs) continue;
    for (const addr of addrs) {
      if (addr.internal) continue;
      entries.push(`${name}:${addr.family}:${addr.address}`);
    }
  }
  entries.sort();
  return entries.join("|");
}

const lazyMcpKeyPrefix = (serverName: string) => `${serverName}\0`;

/** Panes in different projects, or with edited server settings, must not share one MCP process. */
function lazyMcpKey(server: McpServerRecord, cwd: string): string {
  return lazyMcpKeyPrefix(server.name) + JSON.stringify([cwd, server.transport]);
}

/** The same call seen by the hook and by our MCP server, which need not agree on the order of keys. */
function toolCallKey(name: string, args: unknown): string {
  const sorted = (_key: string, value: unknown) =>
    value && typeof value === "object" && !Array.isArray(value)
      ? Object.fromEntries(Object.entries(value).sort(([a], [b]) => (a < b ? -1 : 1)))
      : value;
  return `${name} ${JSON.stringify(args ?? {}, sorted)}`;
}

export class Bridge {
  readonly #paths: TuiPaths;
  readonly #push: PushEvent;
  readonly #subagents: SubagentTracker;
  readonly #startedAt = Date.now();
  readonly #runtime: ManagedRuntime.ManagedRuntime<any, any>;
  readonly #driverMap = new Map<string, AnyProviderDriver<any, any>>();
  readonly #loadedInstances = new Map<string, { instance: ProviderInstance; scope: Scope.Closeable }>();
  /** Instances that somebody besides the probe of all harnesses has asked for. */
  readonly #claimedInstances = new Set<string>();
  readonly #snapshotsRefreshedAt = new WeakMap<ProviderInstance, number>();
  readonly #loadingInstances = new Map<string, Promise<ProviderInstance>>();
  readonly #sessions = new Map<string, TuiSession>();
  readonly #sharedRuntimes = new Map<string, ActiveRuntimeEntry>();
  readonly #openingSharedRuntimes = new Map<string, Promise<ActiveRuntimeEntry>>();
  readonly #lazyMcpClients = new Map<string, LazyMcpClient>();
  readonly #mcpTokens = new Map<string, string>();
  readonly #mcpToolCache = new Map<string, { tools: ReadonlyArray<SearchableTool>; fetchedAt: number }>();
  readonly #lastUsageRefreshMs = new Map<string, number>();
  readonly #inflightUsageRefresh = new Map<string, Promise<void>>();
  readonly #driverStatusCache = new Map<string, CachedDriverStatus>();
  #inflightDriverStatusList: Promise<
    ReadonlyArray<{
      readonly kind: string;
      readonly displayName: string;
      readonly oscApp: string;
      readonly loaded: boolean;
      readonly installed: boolean;
      readonly configured: boolean;
      readonly status: string;
      readonly authStatus: string;
      readonly supportsUsage: boolean;
    }>
  > | null = null;
  readonly #skillOptions: SkillManagerOptions;
  readonly #skillUsageCache: SkillUsageCache;
  readonly #skillUpdateChecks = new Map<string, SkillUpdateCheckResult>();
  readonly #mcpEndpoint = new McpEndpoint<TuiSession>({
    sessionOf: (token) => this.#sessions.get(this.#mcpTokens.get(token) ?? ""),
    listTools: (session, mode) => this.#buildAdvertisedMcpTools(session, mode),
    callTool: (session, name, args, gone) => this.#callMcpTool(session, name, args, gone),
  });
  readonly #commandOutput: CommandOutput;
  #lastNetFingerprint = networkFingerprint();
  #netTimer: ReturnType<typeof setInterval> | null = null;
  #diskHygieneTimer: ReturnType<typeof setTimeout> | null = null;
  #continuationFiber: Fiber.Fiber<unknown, unknown> | null = null;
  readonly #continuationDelayTimers = new Map<ReturnType<typeof setTimeout>, string>();
  readonly #driverModelsCachePath: string;
  readonly #persistedDriverModels: Map<string, ReadonlyArray<ServerProviderModel>>;
  readonly #lastKnownLimits: LastKnownLimits;
  #disposed = false;
  #cursorEnvFallbackSource: string | null = null;
  #cachedCursorUsage: { value: CursorDashboardUsageResult; fetchedAt: number } | null = null;
  #inflightCursorUsage: Promise<CursorDashboardUsageResult> | null = null;
  /** Every session runs in Bypass, whatever its own mode says. */
  #bypassAll = false;
  /** Whether a terminal has said on or off since the first one came. */
  #bypassAllChosen = false;
  #safetyPrompts: "ask" | "deny" = "ask";
  /** The user's own dialog for secrets. */
  #secretHook: { readonly command: string; readonly timeoutMs: number } | null = null;
  readonly #secretHelpers: ReturnType<typeof installSecretHelpers>;
  readonly #secretTickets = new SecretTickets();
  /** Who asked last in a session. The same program asking the same again did not like the answer. */
  readonly #askedForSecret = new Map<string, string>();
  /** Who waits for the answer of a session that `#askAside` opened. */
  readonly #asides = new Map<string, PushEvent>();
  readonly #rules: RuleManager;
  /** The context window and the harness's own compaction point last reported, by harness and model. */
  readonly #modelSizes = new Map<string, Pick<TokenUsageInput, "contextWindow" | "autoCompactThreshold">>();
  /** Live Claude SDK queries by threadId, for native flag-settings updates & threshold reads. */
  readonly #claudeQueries = new Map<string, ClaudeAdapterSupport.ClaudeAgentSdkQuerySession>();
  readonly #authFlows = new Map<string, { owner: string; fiber: Fiber.Fiber<unknown, unknown> }>();
  readonly #inspectCursorCompaction: CursorCompactionInspector;

  constructor(
    paths: TuiPaths,
    daemonEntryPath: string,
    push: PushEvent,
    drivers: ReadonlyArray<AnyProviderDriver<any, any>> = BUILT_IN_DRIVERS,
    opts?: {
      readonly inspectCursorCompaction?: CursorCompactionInspector;
    },
  ) {
    this.#paths = paths;
    this.#inspectCursorCompaction = opts?.inspectCursorCompaction ?? inspectCursorCompactionRun;
    this.#rules = new RuleManager(paths.configDir);
    this.#push = (event, sessionId, payload, targetClientId) => {
      if (sessionId !== null) this.#asides.get(sessionId)?.(event, sessionId, payload);
      push(event, sessionId, payload, targetClientId);
    };
    this.#commandOutput = new CommandOutput(this.#push);
    this.#subagents = new SubagentTracker(this.#push, () => this.#bgLogsDir());
    this.#secretHelpers = installSecretHelpers(paths.runtimeDir, paths.socketPath);
    this.#driverModelsCachePath = NodePath.join(paths.cacheDir, "driver-models.json");
    this.#persistedDriverModels = readDriverModelsCache(this.#driverModelsCachePath);
    this.#lastKnownLimits = new LastKnownLimits(NodePath.join(paths.cacheDir, "usage-limits.json"));
    this.#skillOptions = { dataDir: paths.dataDir, cacheDir: paths.cacheDir, skillsDir: paths.skillsDir };
    this.#skillUsageCache = new SkillUsageCache(this.#skillOptions);
    for (const driver of drivers) {
      this.#driverMap.set(driver.driverKind, driver);
    }
    const layer = buildHostLayer(
      paths,
      daemonEntryPath,
      {
        claude: {
          getNativeSettings: (threadId) => {
            const session = this.#sessionByThreadId(threadId);
            if (!session || session.driverKind !== "claudeAgent") return null;
            const nativeCfg = this.#claudeNativeSettingsFor(session);
            session.claudeCustomCompactWindowApplied = claudeAutoCompactWindowTokens(nativeCfg) !== undefined;
            session.claudeCompactionDirty = false;
            return nativeCfg;
          },
          getRules: (threadId) => this.#sessionByThreadId(threadId)?.rules?.block ?? null,
          getPlugins: (threadId) => {
            const session = this.#sessionByThreadId(threadId);
            const skill = session && this.#customizeSkillFor(session);
            return skill ? [skill] : [];
          },
          onPreToolUse: (threadId, toolName, input) => {
            const session = this.#sessionByThreadId(threadId);
            const uiTurn = session?.turnStarts.at(-1)?.uiTurn;
            if (!session || uiTurn === undefined) return;
            const paths = claudeEditPathsFromToolInput(toolName, input);
            if (paths.length === 0) return;
            session.fileRollback.stagePreEditPaths(uiTurn, paths);
            return (allowed: boolean) => {
              if (allowed) session.fileRollback.commitStagedPreEditPaths(uiTurn, paths);
              else session.fileRollback.discardStagedPreEditPaths(uiTurn, paths);
            };
          },
          onQueryOpened: (threadId, query) => {
            this.#claudeQueries.set(threadId, query);
          },
          onQueryClosed: (threadId, query) => {
            if (this.#claudeQueries.get(threadId) === query) {
              this.#claudeQueries.delete(threadId);
              const session = this.#sessionByThreadId(threadId);
              if (session) session.claudeCustomCompactWindowApplied = false;
            }
          },
        },
        codex: {
          getConfig: (threadId) => {
            const session = this.#sessionByThreadId(threadId);
            return session && session.driverKind === "codex"
              ? this.#codexNativeCompactionFor(session)
              : null;
          },
          getRuleEntries: (nativeThreadId) => this.#codexRuleEntries(nativeThreadId),
          skillRoots: [paths.skillsDir],
        },
        opencodeBackgroundCompaction: resolveOpenCodeBackgroundCompaction(paths.configDir),
        idleCompaction: toServerIdleCompaction(resolveIdleCompactionMode(paths.configDir)),
      },
    );
    this.#runtime = ManagedRuntime.make(layer as Layer.Layer<any, any, never>);
    this.#startContinuationConsumer();
    this.#netTimer = setInterval(() => {
      void this.#checkNetworkChange().catch((err) => console.error("[eixo daemon] network check failed:", err));
    }, NETWORK_POLL_MS);
    this.#netTimer.unref();
    this.#diskHygieneTimer = setTimeout(() => {
      this.#diskHygieneTimer = null;
      if (this.#disposed) return;
      maybePruneNativeMediaTempDir();
      pruneStaleFilesInDir(NodePath.join(this.#paths.runtimeDir, "userdata", "attachments"), {
        maxAgeMs: 14 * 24 * 60 * 60 * 1000,
        protectRecentMs: 24 * 60 * 60 * 1000,
      });
      // Written again whenever a session opens Pi.
      pruneStaleFilesInDir(NodePath.join(this.#paths.runtimeDir, "rules"), {
        maxAgeMs: 14 * 24 * 60 * 60 * 1000,
        protectRecentMs: 24 * 60 * 60 * 1000,
      });
      pruneStaleFilesInDir(NodePath.join(this.#paths.dataDir, "tmp"), {
        maxAgeMs: 24 * 60 * 60 * 1000,
        protectRecentMs: 5 * 60 * 1000,
      });
    }, 3_000);
    this.#diskHygieneTimer.unref();
  }

  get hasActiveWork(): boolean {
    for (const session of this.#sessions.values()) {
      if (
        this.#isBusy(session) ||
        session.pendingRequests.size > 0 ||
        session.pendingContinuations.length > 0 ||
        session.pendingBackgroundTaskCount > 0 ||
        session.backgroundTasks.length > 0 ||
        session.clientCalls.size > 0 ||
        // A reload would forget that this turn is to be retried.
        session.pendingRecovery !== null
      ) {
        return true;
      }
    }
    return false;
  }

  listDrivers() {
    return Array.from(this.#driverMap.values()).map((d) => {
      const cached = this.#driverStatusCache.get(d.driverKind);
      return {
        kind: d.driverKind,
        displayName: d.metadata.displayName,
        oscApp: driverToOscApp(d.driverKind),
        loaded: this.#loadedInstances.has(d.driverKind),
        supportsUsage: SAFE_BUILTIN_USAGE_DRIVERS.has(d.driverKind),
        ...(cached
          ? {
              installed: cached.installed,
              configured: cached.configured,
              status: cached.status,
              authStatus: cached.authStatus,
            }
          : {}),
      };
    });
  }

  async listDriversWithStatus(params?: { cwd?: string; fresh?: boolean }) {
    if (!params?.fresh && this.#inflightDriverStatusList) {
      return this.#inflightDriverStatusList;
    }
    const cwd = params?.cwd ?? process.cwd();
    const fresh = params?.fresh === true;
    const now = Date.now();
    const activeDrivers = new Set<string>();
    for (const s of this.#sessions.values()) {
      activeDrivers.add(s.driverKind);
    }

    const work = (async () => {
      const drivers = Array.from(this.#driverMap.values());
      const results = await Promise.all(
        drivers.map(async (d) => {
          const kind = d.driverKind;
          const isLoaded = this.#loadedInstances.has(kind);
          const isActiveSession = activeDrivers.has(kind);
          const cached = this.#driverStatusCache.get(kind);
          if (!fresh && cached && now - cached.checkedAt < DRIVER_STATUS_CACHE_TTL_MS) {
            const configured = cached.configured || isActiveSession;
            return {
              kind,
              displayName: d.metadata.displayName,
              oscApp: driverToOscApp(kind),
              loaded: isLoaded,
              installed: cached.installed || isActiveSession,
              configured,
              status: cached.status,
              authStatus: cached.authStatus,
              supportsUsage: SAFE_BUILTIN_USAGE_DRIVERS.has(kind),
            };
          }

          const hasCandidate =
            isActiveSession ||
            hasLocalDriverCandidate(kind, {
              runtimeDir: this.#paths.runtimeDir,
              loaded: isLoaded,
            });
          if (!hasCandidate) {
            const entry: CachedDriverStatus = {
              installed: false,
              configured: false,
              status: "unconfigured",
              authStatus: "unauthenticated",
              checkedAt: Date.now(),
            };
            this.#driverStatusCache.set(kind, entry);
            return {
              kind,
              displayName: d.metadata.displayName,
              oscApp: driverToOscApp(kind),
              loaded: false,
              installed: false,
              configured: false,
              status: entry.status,
              authStatus: entry.authStatus,
              supportsUsage: SAFE_BUILTIN_USAGE_DRIVERS.has(kind),
            };
          }

          const wasLoaded = this.#loadedInstances.has(kind);
          const disposeProbeInstance = async () => {
            const inUse =
              this.#authFlows.has(kind) || Array.from(this.#sessions.values()).some((s) => s.driverKind === kind);
            if (!wasLoaded && !inUse && !this.#claimedInstances.has(kind)) {
              const loadedEntry = this.#loadedInstances.get(kind);
              if (loadedEntry) {
                this.#loadedInstances.delete(kind);
                await this.#runtime.runPromise(Scope.close(loadedEntry.scope, Exit.void)).catch(() => {});
              }
            }
          };
          let timedOut = false;
          let probeTimer: ReturnType<typeof setTimeout> | null = null;
          let entry: CachedDriverStatus;
          try {
            const probePromise = (async () => {
              const instance = await this.#ensureInstance(kind, undefined, { probe: true });
              const snap = await this.#refreshSnapshot(instance, cwd, { waitForModels: false });
              const authStatus = snap.auth?.status ?? "unknown";
              let configured = isConfiguredDriverSnapshot(snap) || isActiveSession;
              // Preserve Cursor as configured if credentials exist locally and only a transient network error occurred.
              if (
                !configured &&
                kind === "cursor" &&
                snap.installed === true &&
                authStatus === "unknown"
              ) {
                configured = true;
              }
              return {
                installed: Boolean(snap.installed) || isActiveSession,
                configured,
                status: snap.status ?? "unknown",
                authStatus,
                checkedAt: Date.now(),
              } satisfies CachedDriverStatus;
            })();
            // Prevent unhandled rejections and release unclaimed probe scopes if the probe settles after timing out.
            void probePromise.then(
              () => {
                if (timedOut) void disposeProbeInstance();
              },
              () => {
                if (timedOut) void disposeProbeInstance();
              },
            );
            const timeoutPromise = new Promise<CachedDriverStatus>((resolve) => {
              probeTimer = setTimeout(() => {
                timedOut = true;
                resolve({
                  installed: true,
                  configured: isActiveSession || isLoaded,
                  status: "warning",
                  authStatus: "unknown",
                  checkedAt: Date.now(),
                });
              }, DRIVER_PROBE_TIMEOUT_MS);
              probeTimer.unref();
            });
            entry = await Promise.race([probePromise, timeoutPromise]);
          } catch {
            entry = {
              installed: isActiveSession,
              configured: isActiveSession,
              status: "error",
              authStatus: "unknown",
              checkedAt: Date.now(),
            };
          } finally {
            if (probeTimer) clearTimeout(probeTimer);
          }

          // Clean up temporary probe scopes for all non-active drivers loaded only for probing.
          await disposeProbeInstance();

          this.#driverStatusCache.set(kind, entry);
          return {
            kind,
            displayName: d.metadata.displayName,
            oscApp: driverToOscApp(kind),
            loaded: this.#loadedInstances.has(kind),
            installed: entry.installed,
            configured: entry.configured,
            status: entry.status,
            authStatus: entry.authStatus,
            supportsUsage: SAFE_BUILTIN_USAGE_DRIVERS.has(kind),
          };
        }),
      );
      return results;
    })();

    if (!fresh) {
      this.#inflightDriverStatusList = work;
    }
    try {
      return await work;
    } finally {
      if (this.#inflightDriverStatusList === work) {
        this.#inflightDriverStatusList = null;
      }
    }
  }

  async stats(): Promise<DaemonStats> {
    let warmHarnesses = 0;
    let reapedSessions = 0;
    const seenRuntimes = new Set<ActiveRuntimeEntry>();
    for (const s of this.#sessions.values()) {
      if (s.activeRuntime) {
        if (!seenRuntimes.has(s.activeRuntime)) {
          seenRuntimes.add(s.activeRuntime);
          warmHarnesses += 1;
        }
      } else if (s.harnessState === "reaped") {
        reapedSessions += 1;
      }
    }
    let cgroupMemoryBytes: number | null = null;
    try {
      const bytes = await this.#runtime.runPromise(
        Effect.gen(function* () {
          const agentScope = yield* AgentScope;
          const groups = yield* agentScope.controlGroups;
          if (!groups) return null;
          let total = 0;
          for (const sc of groups.scopes) {
            try {
              const raw = NodeFS.readFileSync(NodePath.join("/sys/fs/cgroup", sc.path, "memory.current"), "utf8");
              const n = Number(raw.trim());
              if (Number.isFinite(n)) total += n;
            } catch {}
          }
          return total > 0 ? total : null;
        }),
      );
      cgroupMemoryBytes = bytes;
    } catch {}
    return {
      pid: process.pid,
      uptimeMs: Date.now() - this.#startedAt,
      socketPath: this.#paths.socketPath,
      activeSessions: this.#sessions.size,
      warmHarnesses,
      reapedSessions,
      cgroupMemoryBytes,
      // A harness with other launch arguments is still the same harness.
      loadedDrivers: [...new Set(Array.from(this.#loadedInstances.keys(), (key) => key.split(" ")[0]!))],
    };
  }

  async #prepareAntigravityProfile(instanceId: ProviderInstanceId): Promise<void> {
    const stateDir = NodePath.join(this.#paths.runtimeDir, "userdata");
    const dirs = await this.#runtime.runPromise(
      resolveAntigravityInstanceDirectories(stateDir, instanceId),
    );
    installAntigravityHook(dirs.profile, this.#paths.socketPath);
    syncAntigravitySkill(dirs.profile, customizeSkillDir(this.#paths, NodeOS.homedir()));
    const destDir = NodePath.join(dirs.profile, "antigravity-acp");
    seedAntigravityCredentials(destDir);
  }

  #instanceCacheKey(driverKind: string, acpAgentId?: string): string {
    const trimmed = acpAgentId?.trim();
    return driverKind === "acpRegistry" && trimmed ? `acpRegistry:${trimmed}` : driverKind;
  }

  #rememberLiveModels(cacheKey: string, models: ReadonlyArray<ServerProviderModel>): boolean {
    if (models.length === 0) return false;
    const prev = this.#persistedDriverModels.get(cacheKey);
    if (prev && JSON.stringify(prev) === JSON.stringify(models)) {
      return false;
    }
    this.#persistedDriverModels.set(cacheKey, models);
    writeDriverModelsCache(this.#driverModelsCachePath, this.#persistedDriverModels);
    return true;
  }

  #getKnownLiveModels(
    driverKind: string,
    acpAgentId?: string,
    snapModels?: ReadonlyArray<ServerProviderModel>,
  ): ReadonlyArray<ServerProviderModel> {
    const cacheKey = this.#instanceCacheKey(driverKind, acpAgentId);
    if (snapModels && snapModels.length > 0) {
      this.#rememberLiveModels(cacheKey, snapModels);
      return snapModels;
    }
    return this.#persistedDriverModels.get(cacheKey) ?? [];
  }

  async #reloadInstance(driverKindRaw: string, acpAgentId?: string, opts?: { skipCursorEnvFallback?: boolean }): Promise<ProviderInstance> {
    const driverKind = normalizeDriverArg(driverKindRaw);
    const cacheKey = this.#instanceCacheKey(driverKind, acpAgentId);
    for (const s of this.#sessions.values()) {
      if (this.#instanceCacheKey(s.driverKind, s.acpAgentId) === cacheKey) {
        await this.#releaseSessionRuntime(s, "reaped").catch(() => {});
      }
    }
    for (const [key, loaded] of Array.from(this.#loadedInstances)) {
      if (key !== cacheKey && !key.startsWith(`${cacheKey} `)) continue;
      this.#loadedInstances.delete(key);
      await this.#runtime.runPromise(Scope.close(loaded.scope, Exit.void)).catch(() => {});
    }
    if (driverKind === "cursor") {
      this.#cursorEnvFallbackSource = null;
    }
    this.#driverStatusCache.delete(driverKind);
    return this.#ensureInstance(driverKind, acpAgentId, opts);
  }

  async #ensureInstance(
    driverKindRaw: string,
    acpAgentId?: string,
    opts?: { skipCursorEnvFallback?: boolean; launch?: LeanLaunch; probe?: boolean },
  ): Promise<ProviderInstance> {
    const driverKind = normalizeDriverArg(driverKindRaw);
    const cacheKey = this.#instanceCacheKey(driverKind, acpAgentId) + (opts?.launch ? ` ${opts.launch.args}` : "");
    // The probe closes what it opened, but a session may be waiting for the same instance.
    if (!opts?.probe) this.#claimedInstances.add(cacheKey);
    const existing = this.#loadedInstances.get(cacheKey);
    if (existing) return existing.instance;
    const inflight = this.#loadingInstances.get(cacheKey);
    if (inflight) return inflight;

    const load = (async () => {
      const driver = this.#driverMap.get(driverKind);
      if (!driver) {
        throw new Error(`Unknown provider driver '${driverKindRaw}'. Available: ${Array.from(this.#driverMap.keys()).join(", ")}`);
      }
      const trimmedAcp = acpAgentId?.trim();
      const instanceId =
        driverKind === "acpRegistry" && trimmedAcp
          ? ProviderInstanceId.make(`acpRegistry:${trimmedAcp}`)
          : defaultInstanceIdForDriver(ProviderDriverKind.make(driverKind));
      if (driverKind === "antigravity") {
        await this.#prepareAntigravityProfile(instanceId);
      }
      const instanceEnv = defaultInstanceEnvForDriver(driverKind);
      if (driverKind === "cursor") {
        const hasStoredCreds = seedCursorCredentialsIfNeeded(this.#paths.runtimeDir, instanceId);
        this.#cursorEnvFallbackSource = null;
        if (!process.env.CURSOR_API_KEY?.trim() && !hasStoredCreds && !opts?.skipCursorEnvFallback) {
          const found = discoverCursorApiKeyFromEnvFiles();
          if (found) {
            instanceEnv.push({ name: "CURSOR_API_KEY", value: found.apiKey, sensitive: true });
            this.#cursorEnvFallbackSource = found.sourcePath;
          }
        }
      }
      if (driverKind === "opencode" && !process.env.OPENCODE_CONFIG_DIR) {
        const value = openCodeConfigDir(this.#paths.runtimeDir, customizeSkillDir(this.#paths, NodeOS.homedir()));
        if (value) instanceEnv.push({ name: "OPENCODE_CONFIG_DIR", value, sensitive: false });
      }
      instanceEnv.push(...(opts?.launch?.environment ?? []));
      const baseConfig = driver.defaultConfig();
      const config = opts?.launch
        ? { ...(baseConfig as Record<string, unknown>), launchArgs: opts.launch.args }
        :
        driverKind === "acpRegistry" && trimmedAcp
          ? { ...(baseConfig as Record<string, unknown>), source: "registry", agentId: trimmedAcp }
          : baseConfig;
      const scope = await this.#runtime.runPromise(Scope.make());
      try {
        const instance = await this.#runtime.runPromise(
          driver
            .create({
              instanceId,
              displayName: driverKind === "acpRegistry" && trimmedAcp ? `ACP (${trimmedAcp})` : driver.metadata.displayName,
              enabled: true,
              environment: instanceEnv,
              config,
              // Only Antigravity gates its official `agy usage --json` CLI behind `usageAccess`.
              // Setting `usageAccess: true` for `claudeAgent` would unlock an unofficial OAuth HTTP call
              // in ClaudeResetCredits; Claude's official Agent SDK `get_usage` and Codex's official
              // `account/rateLimits/read` run without `usageAccess`.
              usageAccess: Effect.succeed(driverKind === "antigravity"),
            })
            .pipe(Scope.provide(scope)),
        );
        this.#loadedInstances.set(cacheKey, { instance, scope });
        return instance;
      } catch (err) {
        await this.#runtime.runPromise(Scope.close(scope, Exit.void)).catch(() => {});
        throw err;
      }
    })();
    this.#loadingInstances.set(cacheKey, load);
    try {
      return await load;
    } finally {
      this.#loadingInstances.delete(cacheKey);
    }
  }

  async #refreshSnapshot(
    instance: ProviderInstance,
    cwd: string,
    opts?: { waitForModels?: boolean; maxAgeMs?: number },
  ): Promise<ServerProvider> {
    const waitForModels = opts?.waitForModels !== false && instance.driverKind !== "antigravity";
    // Asking the harness again can take seconds.
    const age = Date.now() - (this.#snapshotsRefreshedAt.get(instance) ?? 0);
    const refresh = opts?.maxAgeMs === undefined || age > opts.maxAgeMs;
    const isUsable = (snap: ServerProvider) => isConfiguredDriverSnapshot(snap) && (snap.models?.length ?? 0) > 0;
    const isUnchecked = instance.snapshot.isAwaitingFirstCheck ?? Effect.succeed(false);
    const snap = await this.#runtime.runPromise(
      Effect.gen(function* () {
        let isFresh = !refresh;
        if (!isFresh && (yield* isUnchecked)) {
          // Loading the instance started a check. A refresh would wait for it, and then do it all again.
          yield* Effect.sleep("10 millis").pipe(
            Effect.andThen(isUnchecked),
            Effect.repeat({ while: (unchecked) => unchecked }),
            Effect.timeoutOption("15 seconds"),
          );
          isFresh = !(yield* isUnchecked) && isUsable(yield* instance.snapshot.getSnapshot);
        }
        if (!isFresh) yield* instance.snapshot.refresh.pipe(Effect.ignore);
        let machine = yield* instance.snapshot.getSnapshot;
        if (waitForModels) {
          // Cold drivers (especially Antigravity on first boot) can return an empty model list briefly.
          for (let i = 0; i < 6 && (machine.models?.length ?? 0) === 0; i++) {
            if (machine.auth.status === "unauthenticated" || machine.status === "error" || machine.installed === false) {
              break;
            }
            yield* Effect.sleep("500 millis");
            machine = yield* instance.snapshot.getSnapshot;
          }
        }
        if (instance.snapshotForCwd) {
          return yield* instance.snapshotForCwd(cwd).pipe(Effect.orElseSucceed(() => machine));
        }
        return machine;
      }),
    );
    if (refresh) {
      if (isUsable(snap)) this.#snapshotsRefreshedAt.set(instance, Date.now());
      // What went wrong may be right by now.
      else this.#snapshotsRefreshedAt.delete(instance);
    }
    return snap;
  }

  async authStatus(driverKindRaw: string, cwd: string) {
    const instance = await this.#ensureInstance(driverKindRaw);
    const snap = await this.#refreshSnapshot(instance, cwd, { waitForModels: false });
    const hint =
      snap.auth.status === "unauthenticated"
        ? instance.driverKind === "antigravity"
          ? "Run `agy acp --login` in a terminal to authenticate Antigravity."
          : instance.driverKind === "cursor"
            ? "Run `/login` to sign in with Grok Build (Cursor), or set CURSOR_API_KEY."
            : instance.auth
              ? `Run \`/login\` to sign in with ${instance.displayName ?? instance.driverKind}.`
              : null
        : null;
    return {
      driver: instance.driverKind,
      auth: snap.auth,
      canAuthenticate: snap.setup?.canAuthenticate ?? Boolean(instance.auth),
      canLogout: snap.auth.canLogout ?? false,
      ...(instance.driverKind === "cursor" && this.#cursorEnvFallbackSource
        ? { envSource: this.#cursorEnvFallbackSource }
        : {}),
      hint,
    };
  }

  async #stopSessionsForDriver(driverKind: string): Promise<void> {
    for (const s of this.#sessions.values()) {
      if (s.driverKind === driverKind) {
        await this.#releaseSessionRuntime(s, "reaped").catch(() => {});
      }
    }
  }

  async authStart(params: { driver: string; sessionId?: string; cwd?: string }) {
    const driverKind = normalizeDriverArg(params.driver);
    let instance = await this.#ensureInstance(driverKind);
    if (driverKind === "cursor" && this.#cursorEnvFallbackSource && !process.env.CURSOR_API_KEY?.trim()) {
      // Allow explicit `/login` browser sign-in to replace an auto-discovered native-agent.env fallback.
      instance = await this.#reloadInstance(driverKind, undefined, { skipCursorEnvFallback: true });
    }
    if (!instance.auth) {
      const cliHint =
        driverKind === "antigravity"
          ? "Run `agy acp --login` in a terminal to authenticate Antigravity."
          : `${instance.displayName ?? driverKind} does not support in-app browser sign-in.`;
      return { ok: false, unsupported: true, driver: driverKind, message: cliHint };
    }
    const existing = this.#authFlows.get(driverKind);
    if (existing) {
      this.#authFlows.delete(driverKind);
      await this.#runtime.runPromise(Fiber.interrupt(existing.fiber)).catch(() => {});
    }
    const owner = params.sessionId ? `tui:${params.sessionId}` : `tui:${driverKind}`;
    const authCtrl = instance.auth;
    const stopSessions = Effect.promise(() => this.#stopSessionsForDriver(driverKind));
    const sessionId = params.sessionId ?? null;
    const cwd = params.cwd ?? process.cwd();
    const self = this;

    const subFiber = this.#runtime.runFork(
      authCtrl.subscribe(owner).pipe(
        Stream.runForEach((state) =>
          Effect.sync(() => {
            self.#push("auth.updated", sessionId, {
              driver: driverKind,
              ...state,
            });
            self.#driverStatusCache.delete(driverKind);
            if (driverKind === "cursor") {
              self.#cachedCursorUsage = null;
              clearCursorDashboardTokenCache();
            }
            if (state.phase === "succeeded") {
              self.#forgetLimits(driverKind);
              void (async () => {
                try {
                  const snap = await self.#refreshSnapshot(instance, cwd, { waitForModels: true });
                  const liveModels = self.#getKnownLiveModels(driverKind, undefined, snap.models);
                  for (const s of self.#sessions.values()) {
                    if (s.driverKind !== driverKind) continue;
                    s.cachedModels = liveModels;
                    if (snap.usageLimits) s.cachedUsageLimits = snap.usageLimits;
                    const resolved = resolveModelAndTraits({
                      driverKind,
                      providerDisplayName: instance.displayName ?? driverKind,
                      models: liveModels,
                      requestedModel: s.modelSelection.model === "default" ? undefined : s.modelSelection.model,
                      requestedEffort: s.preferredEffort ?? undefined,
                      requestedSpeed: s.preferredSpeed ?? undefined,
                    });
                    s.cachedDescriptors = resolved.descriptors;
                    self.#push("session.models_updated", s.sessionId, {
                      driver: driverKind,
                      models: serializeModels(liveModels, s.modelSelection.model),
                      model: s.modelSelection.model,
                      modelName: liveModels.find((m) => m.slug === s.modelSelection.model)?.name ?? resolved.modelName,
                      effort: s.preferredEffort,
                      speed: s.preferredSpeed,
                      optionDescriptors: serializeOptionDescriptors(s.cachedDescriptors),
                      quotaPill: self.#quotaPillForSession(s),
                    });
                    self.#refreshSessionUsageBackground(s, { force: true });
                  }
                } catch {}
              })();
            }
          }),
        ),
        Effect.ignore,
      ),
    );
    this.#authFlows.set(driverKind, { owner, fiber: subFiber });

    const initialState = await this.#runtime.runPromise(authCtrl.start(owner, stopSessions));
    this.#push("auth.updated", sessionId, {
      driver: driverKind,
      ...initialState,
    });
    return { ok: true, driver: driverKind, state: initialState };
  }

  async authCancel(params: { driver: string; flowId: string; sessionId?: string }) {
    const driverKind = normalizeDriverArg(params.driver);
    const instance = await this.#ensureInstance(driverKind);
    if (!instance.auth) {
      return { ok: false, unsupported: true, driver: driverKind, message: "No active sign-in flow." };
    }
    const flow = this.#authFlows.get(driverKind);
    const owner = flow?.owner ?? (params.sessionId ? `tui:${params.sessionId}` : `tui:${driverKind}`);
    const state = await this.#runtime.runPromise(instance.auth.cancel(owner, params.flowId));
    if (flow) {
      this.#authFlows.delete(driverKind);
      await this.#runtime.runPromise(Fiber.interrupt(flow.fiber)).catch(() => {});
    }
    this.#push("auth.updated", params.sessionId ?? null, {
      driver: driverKind,
      ...state,
    });
    return { ok: true, driver: driverKind, state };
  }

  async authLogout(params: { driver: string; sessionId?: string; cwd?: string }) {
    const driverKind = normalizeDriverArg(params.driver);
    const instance = await this.#ensureInstance(driverKind);
    if (!instance.auth) {
      return {
        ok: false,
        unsupported: true,
        driver: driverKind,
        message: `${instance.displayName ?? driverKind} does not support in-app sign-out.`,
      };
    }
    const stopSessions = Effect.promise(() => this.#stopSessionsForDriver(driverKind));
    const state = await this.#runtime.runPromise(instance.auth.logout(stopSessions));
    this.#driverStatusCache.delete(driverKind);
    this.#forgetLimits(driverKind);
    if (driverKind === "cursor") {
      this.#cachedCursorUsage = null;
      clearCursorDashboardTokenCache();
    }
    this.#push("auth.updated", params.sessionId ?? null, {
      driver: driverKind,
      ...state,
    });
    return { ok: true, driver: driverKind, state };
  }

  async probeDriver(driverKindRaw: string, cwd: string) {
    const instance = await this.#ensureInstance(driverKindRaw);
    const snap = await this.#refreshSnapshot(instance, cwd);
    const caps = await this.#runtime.runPromise(
      instance.orchestrationAdapter.getCapabilities().pipe(Effect.orElseSucceed(() => null)),
    );
    const knownModels = this.#getKnownLiveModels(instance.driverKind, undefined, snap.models);
    const effectiveModels =
      knownModels.length > 0 ? knownModels : buildFallbackModels(instance.driverKind);
    return {
      driver: instance.driverKind,
      oscApp: driverToOscApp(instance.driverKind),
      displayName: instance.displayName ?? instance.driverKind,
      installed: snap.installed,
      status: snap.status,
      version: snap.version,
      auth: snap.auth,
      models: serializeModels(effectiveModels),
      slashCommands: snap.slashCommands ?? [],
      capabilities: caps,
    };
  }

  async #fetchCursorDashboardUsageIfNeeded(fresh: boolean): Promise<CursorDashboardUsageResult> {
    const now = Date.now();
    const cached = this.#cachedCursorUsage;
    const cachedHasData = Boolean(cached && (cached.value.windows.length > 0 || cached.value.spend !== null));
    const ttlMs = cachedHasData ? BG_USAGE_REFRESH_MIN_MS : 5_000;
    if (!fresh && cached && now - cached.fetchedAt < ttlMs) {
      return cached.value;
    }
    if (this.#inflightCursorUsage) {
      return this.#inflightCursorUsage;
    }
    const task = (async () => {
      const cursorInstanceId = ProviderInstanceId.make("cursor");
      seedCursorCredentialsIfNeeded(this.#paths.runtimeDir, cursorInstanceId);
      const storedApiKey = await this.#runtime
        .runPromise(readStoredCursorApiKey(cursorInstanceId).pipe(Effect.orElseSucceed(() => undefined)))
        .catch(() => undefined);
      const res = await fetchCursorDashboardUsage({ storedApiKey });
      const hasData = res.windows.length > 0 || res.spend !== null;
      if (!hasData && res.error) {
        console.error(
          `[eixo] cursor usage fetch failed (tokenSource=${res.tokenSource ?? "none"}): ${res.error}`,
        );
      }
      if (hasData || !cachedHasData) {
        this.#cachedCursorUsage = { value: res, fetchedAt: Date.now() };
      }
      return hasData ? res : (cachedHasData && cached ? cached.value : res);
    })();
    this.#inflightCursorUsage = task;
    try {
      return await task;
    } finally {
      if (this.#inflightCursorUsage === task) {
        this.#inflightCursorUsage = null;
      }
    }
  }

  /** What to show of the quota: `live`, or the last known when the harness does not say. */
  #limitsToShow(driverKind: string, acpAgentId: string | undefined, live: ServerProviderUsageLimits | null) {
    const cursorDash = driverKind === "cursor" ? this.#cachedCursorUsage?.value : null;
    const limits = effectiveLimitsWithCursorFallback(driverKind, live, cursorDash);
    if (cursorDash?.spend) return limits;
    return this.#lastKnownLimits.resolve(this.#instanceCacheKey(driverKind, acpAgentId), limits);
  }

  /** After signing in or out: the quota was that of another account. */
  #forgetLimits(driverKind: string): void {
    for (const s of this.#sessions.values()) if (s.driverKind === driverKind) s.cachedUsageLimits = null;
    this.#lastKnownLimits.forget(driverKind);
  }

  #quotaPillForSession(session: TuiSession): string | null {
    const cursorDash = session.driverKind === "cursor" ? this.#cachedCursorUsage?.value : null;
    const limits = this.#limitsToShow(session.driverKind, session.acpAgentId, session.cachedUsageLimits);
    return computeQuotaPill(limits, cursorDash?.spend ?? null);
  }

  #refreshSessionUsageBackground(session: TuiSession, opts?: { force?: boolean }): void {
    const driverKind = session.driverKind;
    if (!SAFE_BUILTIN_USAGE_DRIVERS.has(driverKind)) return;
    const cacheKey = this.#instanceCacheKey(driverKind, session.acpAgentId);
    const instance = this.#loadedInstances.get(cacheKey)?.instance;
    if (!instance) return;
    if (this.#inflightUsageRefresh.has(cacheKey)) return;
    const now = Date.now();
    const last = this.#lastUsageRefreshMs.get(cacheKey) ?? 0;
    if (!opts?.force && now - last < BG_USAGE_REFRESH_MIN_MS) return;
    this.#lastUsageRefreshMs.set(cacheKey, now);

    const task = (async () => {
      await Promise.resolve();
      if (instance.snapshot.refreshUsage) {
        await this.#runtime
          .runPromise(instance.snapshot.refreshUsage({ fresh: false }).pipe(Effect.ignore))
          .catch(() => {});
      }
      const snap = await this.#runtime
        .runPromise(instance.snapshot.getSnapshot.pipe(Effect.orElseSucceed(() => null)))
        .catch(() => null);
      const limits = snap?.usageLimits ?? null;
      const cursorDashboard =
        driverKind === "cursor" && (limits?.windows?.length ?? 0) === 0
          ? await this.#fetchCursorDashboardUsageIfNeeded(Boolean(opts?.force))
          : null;
      for (const s of this.#sessions.values()) {
        if (this.#instanceCacheKey(s.driverKind, s.acpAgentId) !== cacheKey) continue;
        s.cachedUsageLimits = limits;
        const payload = serializeUsagePayload(
          s.driverKind,
          this.#limitsToShow(s.driverKind, s.acpAgentId, limits),
          s.lastTokenUsage,
          s.sessionUsage,
          cursorDashboard,
        );
        this.#push("usage.updated", s.sessionId, payload);
      }
    })();
    this.#inflightUsageRefresh.set(cacheKey, task);
    void task
      .catch((err) => console.error(`[eixo daemon] could not refresh the usage of ${driverKind}:`, err))
      .finally(() => {
        if (this.#inflightUsageRefresh.get(cacheKey) === task) this.#inflightUsageRefresh.delete(cacheKey);
      });
  }

  #buildSessionInfo(session: TuiSession, caps: unknown, ambiguousModels: ReadonlyArray<ServerProviderModel> = []) {
    const limits = this.#limitsToShow(session.driverKind, session.acpAgentId, session.cachedUsageLimits);
    const knownModels =
      session.cachedModels.length > 0
        ? session.cachedModels
        : this.#getKnownLiveModels(session.driverKind, session.acpAgentId);
    const models = knownModels.length > 0 ? knownModels : buildFallbackModels(session.driverKind);
    const chosen = models.find((m) => m.slug === session.modelSelection.model);
    return {
      sessionId: session.sessionId,
      driver: session.driverKind,
      oscApp: driverToOscApp(session.driverKind),
      displayName: this.#driverMap.get(session.driverKind)?.metadata.displayName ?? session.driverKind,
      cwd: session.cwd,
      model: session.modelSelection.model,
      modelName: chosen?.name ?? null,
      effort: session.preferredEffort,
      speed: session.preferredSpeed,
      interactionMode: session.runtimePolicy.interactionMode,
      runtimeMode: session.runtimePolicy.runtimeMode,
      runtimeModes: session.runtimeModes,
      bypassAll: this.#bypassAll,
      modeNextTurn: this.#modeWaitsForNextTurn(session),
      nativeThreadId: session.providerThread?.nativeThreadRef?.nativeId ?? null,
      title: session.title,
      harnessState: session.harnessState,
      models: serializeModels(models, session.modelSelection.model),
      optionDescriptors: serializeOptionDescriptors(session.cachedDescriptors),
      slashCommands: rankSlashCommands("", session.cachedSlashCommands, session.cachedSkills, driverToOscApp(session.driverKind)),
      capabilities: caps,
      ambiguousModels: serializeModels(ambiguousModels),
      quotaPill: this.#quotaPillForSession(session),
      usageSummary:
        limits ||
        (session.driverKind === "cursor" &&
          this.#cachedCursorUsage &&
          (this.#cachedCursorUsage.value.windows.length > 0 || this.#cachedCursorUsage.value.spend !== null)) ||
        session.lastTokenUsage ||
        session.sessionUsage.turns > 0
          ? serializeUsagePayload(
              session.driverKind,
              limits,
              session.lastTokenUsage,
              session.sessionUsage,
              session.driverKind === "cursor" ? this.#cachedCursorUsage?.value : null,
            )
          : null,
      parentSessionId: session.parentSessionId,
      sessionUsage: { ...session.sessionUsage },
      bgCompactionState: session.bgCompactionState,
      compactionMode: this.#compactionMode(session),
      isRunning: session.startingTurn || (session.activeTurnId !== null && !session.autoCompacting),
      pendingRequests: Array.from(session.pendingRuntimeRequests, ([id, request]) => ({
        ...request,
        ...session.pendingRequestDetails.get(id),
      })),
      pendingBackgroundTasks: session.pendingBackgroundTaskCount,
      backgroundTasks: session.backgroundTasks,
      subagents: Array.from(session.subagents.values()).map((r) => this.#subagents.snapshot(r)),
      pendingRecovery: session.pendingRecovery
        ? {
            kind: session.pendingRecovery.kind,
            reason: session.pendingRecovery.reason,
            attempt: session.pendingRecovery.attempt,
            maxAttempts: session.pendingRecovery.maxAttempts,
            retryAtMs: session.pendingRecovery.retryAtMs,
            resetAt: session.pendingRecovery.resetAt,
            message: session.pendingRecovery.message,
          }
        : null,
    };
  }

  async createSession(params: {
    sessionId?: string;
    driver: string;
    cwd: string;
    model?: string;
    effort?: string;
    speed?: string;
    interactionMode?: string;
    runtimeMode?: string;
    nativeThreadId?: string;
    acpAgentId?: string;
    handoffContext?: string;
    title?: string;
    titleLocked?: boolean;
    enabledMcpServers?: ReadonlyArray<string>;
    deferredMcp?: boolean;
    backgroundCompactionEnabled?: boolean;
    autoCompactPercent?: number | null;
    recoveryConfig?: TurnRecoveryConfigOverrides;
    headless?: boolean;
    userPresent?: boolean;
    mediaEnabled?: boolean;
    parentSessionId?: string;
    environment?: Record<string, string>;
    inheritSkills?: boolean;
    inheritMcp?: boolean;
    toolset?: string;
    clientTools?: ReadonlyArray<ClientToolDefinition>;
    instructions?: string | null;
  }) {
    const clientTools = parseClientTools(params.clientTools);
    const environment = parseSessionEnvironment(params.environment);
    const parentSessionId = params.parentSessionId?.trim() || null;
    const driverKind = normalizeDriverArg(params.driver);
    const instance = await this.#ensureInstance(driverKind, params.acpAgentId);
    const checkedAt = this.#snapshotsRefreshedAt.get(instance);
    const snap = await this.#refreshSnapshot(instance, params.cwd, { maxAgeMs: SNAPSHOT_MAX_AGE_MS });
    const caps = await this.#runtime.runPromise(
      instance.orchestrationAdapter.getCapabilities().pipe(Effect.orElseSucceed(() => null)),
    );

    const sessionId = params.sessionId?.trim() || `s-${NodeCrypto.randomUUID().slice(0, 8)}`;
    const threadId = ThreadId.make(`thread:${sessionId}`);
    const now = new Date().toISOString();
    const knownLiveModels = this.#getKnownLiveModels(driverKind, params.acpAgentId, snap.models);
    const fallbackModels = buildFallbackModels(driverKind);
    const resolved = resolveModelAndTraits({
      driverKind,
      providerDisplayName: instance.displayName ?? driverKind,
      models: knownLiveModels,
      fallbackModels,
      requestedModel: params.model,
      requestedEffort: params.effort,
      requestedSpeed: params.speed,
    });

    const interactionMode: ProviderInteractionMode =
      params.interactionMode === "plan" ? "plan" : DEFAULT_PROVIDER_INTERACTION_MODE;
    let runtimeMode: RuntimeMode =
      params.runtimeMode === "approval-required" ||
      params.runtimeMode === "auto-accept-edits" ||
      params.runtimeMode === "auto" ||
      params.runtimeMode === "full-access"
        ? params.runtimeMode
        : "approval-required";
    const runtimeModes = supportedModes(snap);
    if (runtimeModes.length > 0 && !runtimeModes.includes(runtimeMode)) {
      runtimeMode = nearestRuntimeMode(runtimeMode, runtimeModes);
    }

    const modelSelection: ModelSelection = {
      instanceId: instance.instanceId,
      model: resolved.model,
      ...(resolved.options.length > 0 ? { options: resolved.options } : {}),
    };

    const mcpOverrides = new Map<string, { enabled?: boolean; deferred?: boolean }>();
    if (Array.isArray(params.enabledMcpServers) && params.enabledMcpServers.length > 0) {
      for (const name of params.enabledMcpServers) {
        if (name.trim()) {
          mcpOverrides.set(name.trim(), {
            enabled: true,
            ...(params.deferredMcp !== undefined ? { deferred: params.deferredMcp } : {}),
          });
        }
      }
    }
    const mcpToken = NodeCrypto.randomBytes(24).toString("hex");

    const explicitTitle = normalizeSessionTitle(params.title);
    const isPlaceholderTitle =
      !explicitTitle || explicitTitle === "eixo" || explicitTitle === "eixo session";
    const initialTitle = isPlaceholderTitle ? "eixo" : explicitTitle;
    const initialTitleSource: SessionTitleSource = isPlaceholderTitle
      ? "default"
      : params.titleLocked
        ? "manual"
        : "generated";

    const appThread: OrchestrationV2AppThread = {
      id: threadId,
      projectId: null,
      title: isPlaceholderTitle ? "eixo session" : initialTitle,
      lineage: {
        parentThreadId: parentSessionId ? ThreadId.make(`thread:${parentSessionId}`) : null,
        relationshipToParent: parentSessionId ? "subagent" : null,
        rootThreadId: ThreadId.make(`thread:${parentSessionId ?? sessionId}`),
      },
      providerInstanceId: instance.instanceId,
      modelSelection,
      runtimeMode,
      interactionMode,
      createdBy: "user",
      creationSource: "server",
      archivedAt: null,
      deletedAt: null,
      settledAt: null,
      settledOverride: null,
      snoozedUntil: null,
      createdAt: now,
      updatedAt: now,
      activeProviderThreadId: null,
    } as unknown as OrchestrationV2AppThread;

    const rawSkills = "skills" in snap && Array.isArray((snap as { skills?: unknown }).skills)
      ? (snap as { skills: ReadonlyArray<{ name: string; description?: string | null }> }).skills
      : [];

    const headless = params.headless === true;
    const mediaEnabled = !headless && params.mediaEnabled !== false;
    const session: TuiSession = {
      sessionId,
      threadId,
      driverKind,
      instanceId: instance.instanceId,
      cwd: params.cwd,
      acpAgentId: params.acpAgentId,
      createdAt: now,
      appThread,
      modelSelection,
      runtimePolicy: {
        runtimeMode,
        interactionMode,
        cwd: params.cwd,
        ...(Object.keys(environment).length > 0
          ? { environment: Object.fromEntries(Object.entries(environment).map(([k, v]) => [k, Redacted.make(v)])) }
          : {}),
      },
      providerThread: params.nativeThreadId
        ? ({
            id: `pthread:${sessionId}`,
            appThreadId: threadId,
            providerInstanceId: instance.instanceId,
            providerSessionId: null,
            driver: ProviderDriverKind.make(driverKind),
            nativeThreadRef: {
              driver: ProviderDriverKind.make(driverKind),
              nativeId: params.nativeThreadId,
              strength: "strong",
            },
            nativeConversationHeadRef: null,
            ...(driverKind === "cursor" ? { nativeMetadata: { cursorStoreCwd: params.cwd } } : {}),
            status: "idle",
            createdAt: now,
            updatedAt: now,
          } as unknown as OrchestrationV2ProviderThread)
        : null,
      activeRuntime: null,
      harnessState: "cold",
      activeTurnId: null,
      activeProviderTurnId: null,
      pendingInterrupt: false,
      runNonce: NodeCrypto.randomUUID().slice(0, 8),
      nextRunExecutionSeq: 0,
      activeRunOrdinal: 0,
      activeProviderTurnOrdinal: 0,
      pendingRequests: new Set(),
      pendingRequestDetails: new Map(),
      pendingRuntimeRequests: new Map(),
      heldRequests: new Map(),
      silentRequests: new Set(),
      userRequests: new UserRequests(),
      grants: new Set(),
      harnessHoldsGrants: false,
      turnMode: null,
      toldMode: null,
      completedAssistantIds: new Set(),
      itemDetailCache: new ItemDetails(),
      lastActivityMs: Date.now(),
      idleTimer: null,
      recoveryTimer: null,
      pendingRecovery: null,
      autoResumeAttempt: 0,
      lastUsageLimitResetAt: null,
      recoveryOverrides: params.recoveryConfig ?? null,
      lastFailure: null,
      canResumeRuntime: caps?.turns?.supportsNativeResume !== false,
      handoffContext: params.nativeThreadId ? null : (params.handoffContext ?? null),
      resumeFallbackContext: params.handoffContext ?? null,
      handoffLoss: null,
      pendingPromptText: "",
      lastAssistantTextByItem: new Map(),
      lastReasoningTextByItem: new Map(),
      cachedModels: knownLiveModels,
      cachedDescriptors: resolved.descriptors,
      cachedSlashCommands: harnessCommands(driverKind, snap.slashCommands),
      cachedSkills: rawSkills,
      cachedUsageLimits: snap.usageLimits ?? null,
      preferredEffort: resolved.effort,
      preferredSpeed: resolved.speed,
      title: initialTitle,
      titleSource: initialTitleSource,
      titleGenerated: !isPlaceholderTitle,
      lastTokenUsage: null,
      turnLastTokenUsage: null,
      sessionUsage: emptySessionUsage(),
      backgroundCompactionEnabled: params.backgroundCompactionEnabled ?? true,
      autoCompactPercent:
        typeof params.autoCompactPercent === "number" && Number.isFinite(params.autoCompactPercent) && params.autoCompactPercent > 0
          ? Math.min(95, Math.max(20, Math.round(params.autoCompactPercent)))
          : null,
      idleCompactionModeOverride: null,
      codexCompactionDirty: false,
      claudeCustomCompactWindowApplied: false,
      claudeCompactionDirty: false,
      autoCompactTokens: null,
      harnessCompactPoint: undefined,
      compactFloor: 0,
      prepareFloor: 0,
      bgCompactionState: "idle",
      autoCompacting: false,
      autoCompactDone: null,
      prevRunUsedTokens: null,
      lastTurnGrowth: 0,
      preparedCompaction: null,
      preparingCompaction: false,
      compaction: null,
      startingTurn: false,
      startEpoch: 0,
      opening: null,
      openAttempt: 0,
      closing: null,
      stopping: null,
      rewinding: false,
      capturingTurn: null,
      fileRollback: new SessionFileRollbackStore(params.cwd),
      hadPriorTurns: Boolean(params.nativeThreadId),
      mcpToken,
      mcpProviderSessionId: null,
      mcpRegistered: false,
      lastDisabledSkills: [],
      lastDisabledAgentMcpServers: [],
      lastDirectMcpServers: [],
      mcpExposure: null,
      mcpToolList: [],
      hasDeferredMcpServers: false,
      mcpOverrides,
      transcriptSummary: [],
      providerTurns: [],
      turnStarts: [],
      turnFoldEntries: [],
      turnTools: new Map(),
      toolBucketByItem: new Map(),
      toolBucketCounts: new Map(),
      lastBgLogProbeByItem: new Map(),
      lastModelRefreshMs: 0,
      lastPushedModelsKey: null,
      contextAuditTurns: [],
      nextTimelineSeq: 0,
      timelineSeqByItem: new Map(),
      turnStepPhase: 0,
      commandStepPhaseByItem: new Map(),
      latestTodos: [],
      todosSyncHintReason: null,
      supersededPlanIds: new Set(),
      pendingContinuations: [],
      pendingBackgroundTaskCount: 0,
      backgroundTasks: [],
      midTurnBgCommands: new Map(),
      detachedWatch: null,
      stoppedCommand: null,
      stoppedTaskIds: new Set(),
      silentTurnId: null,
      backgroundTaskStartedAt: new Map(),
      backgroundTaskLogs: new Map(),
      backgroundTaskLogByItem: new Map(),
      subagents: new Map(),
      subagentByChildThread: new Map(),
      headless,
      userPresent: params.userPresent ?? !headless,
      runtimeModes,
      lastShellCommand: null,
      earlyAnswers: new Map(),
      mediaEnabled,
      rules: null,
      awaitsCompaction: driverKind === "claudeAgent" && Boolean(params.nativeThreadId),
      parentSessionId,
      environment,
      inheritSkills: params.inheritSkills !== false,
      inheritMcp: params.inheritMcp !== false,
      toolset: parseToolset(params.toolset),
      clientTools,
      clientCalls: new PendingClientCalls(),
      clientInstructions: params.instructions?.trim() || null,
      clientInstructionsAt: null,
      clientNotice: null,
      toolsStale: false,
      steerTexts: new Map(),
    };

    if (this.#sessions.has(sessionId)) {
      await this.closeSession(sessionId, { replaced: true });
    }
    this.#sessions.set(sessionId, session);
    if (driverKind === "opencode") {
      this.#syncOpenCodeServerSettings(session.backgroundCompactionEnabled);
    }
    this.#mcpTokens.set(mcpToken, sessionId);
    this.#scheduleIdleReap(session);
    if (
      session.driverKind !== "antigravity" &&
      session.cachedUsageLimits &&
      session.cachedUsageLimits.windows.length > 0
    ) {
      this.#lastUsageRefreshMs.set(
        this.#instanceCacheKey(session.driverKind, session.acpAgentId),
        Date.now(),
      );
    } else {
      this.#refreshSessionUsageBackground(session);
    }

    // It opened with what the harness said a while ago. An executor can live with that.
    if (!parentSessionId && checkedAt && this.#snapshotsRefreshedAt.get(instance) === checkedAt) {
      void this.#recheckHarness(session, instance);
    }
    return this.#buildSessionInfo(session, caps, resolved.ambiguousCandidates);
  }

  /** Asks the harness again what it offers, and tells the session what is new. */
  async #recheckHarness(session: TuiSession, instance: ProviderInstance): Promise<void> {
    try {
      const snap = await this.#refreshSnapshot(instance, session.cwd);
      if (this.#disposed || this.#sessions.get(session.sessionId) !== session) return;
      if ("skills" in snap && Array.isArray(snap.skills)) session.cachedSkills = snap.skills;
      await this.#refreshLiveModels(session);
    } catch (err) {
      if (!this.#disposed) console.error(`[eixo daemon] could not check ${session.driverKind} again:`, err);
    }
  }

  async attachSession(sessionId: string) {
    const session = this.#sessions.get(sessionId);
    if (!session) {
      return { attached: false as const };
    }
    session.lastActivityMs = Date.now();
    this.#scheduleIdleReap(session);
    const instance = await this.#ensureInstance(session.driverKind, session.acpAgentId);
    const caps = await this.#runtime.runPromise(
      instance.orchestrationAdapter.getCapabilities().pipe(Effect.orElseSucceed(() => null)),
    );
    if (!this.#quotaPillForSession(session)) {
      this.#refreshSessionUsageBackground(session);
    }
    return {
      attached: true as const,
      session: this.#buildSessionInfo(session, caps),
    };
  }

  #getOrCreateLazyMcpClient(server: McpServerRecord, cwd: string): LazyMcpClient {
    const key = lazyMcpKey(server, cwd);
    let client = this.#lazyMcpClients.get(key);
    if (!client) {
      client = new LazyMcpClient(server, { cwd });
      this.#lazyMcpClients.set(key, client);
    }
    return client;
  }

  /** Ends the MCP servers that we run for sessions in this folder. */
  #disposeLazyMcpClients(cwd: string): void {
    for (const [key, client] of this.#lazyMcpClients) {
      if (client.cwd !== cwd) continue;
      client.dispose();
      this.#lazyMcpClients.delete(key);
    }
  }

  async #fetchDeferredToolsForSession(session: TuiSession): Promise<ReadonlyArray<SearchableTool>> {
    const listed = await this.listMcp({ sessionId: session.sessionId });
    const deferredServers = listed.servers.filter((s) => s.enabled && s.deferred);
    const now = Date.now();
    const allTools: Array<SearchableTool> = [];
    for (const srv of deferredServers) {
      const cacheKey = lazyMcpKey(srv, session.cwd);
      const memCached = this.#mcpToolCache.get(cacheKey);
      if (memCached && now - memCached.fetchedAt < MCP_TOOL_CACHE_TTL_MS) {
        allTools.push(...memCached.tools);
        continue;
      }
      const diskCached = readCachedMcpTools(this.#paths.cacheDir, srv, now);
      if (diskCached) {
        this.#mcpToolCache.set(cacheKey, { tools: diskCached.tools, fetchedAt: now });
        allTools.push(...diskCached.tools);
        if (diskCached.isStale) {
          // Serve stale catalog immediately without blocking; refresh in background.
          void (async () => {
            try {
              const client = this.#getOrCreateLazyMcpClient(srv, session.cwd);
              const refreshed = await client.listTools();
              this.#mcpToolCache.set(cacheKey, { tools: refreshed, fetchedAt: Date.now() });
              writeCachedMcpTools(this.#paths.cacheDir, srv, refreshed);
            } catch {}
          })();
        }
        continue;
      }
      try {
        const client = this.#getOrCreateLazyMcpClient(srv, session.cwd);
        const tools = await client.listTools();
        this.#mcpToolCache.set(cacheKey, { tools, fetchedAt: now });
        writeCachedMcpTools(this.#paths.cacheDir, srv, tools, now);
        allTools.push(...tools);
      } catch (err) {
        console.error(`[eixo daemon] MCP listTools failed for ${srv.name}:`, err);
      }
    }
    session.mcpToolList = allTools;
    return allTools;
  }

  #ensureMcpExposure(session: TuiSession): ReturnType<typeof makeMcpToolExposure> {
    if (!session.mcpExposure) {
      session.mcpExposure = makeMcpToolExposure(
        () => session.mcpToolList,
        () => Effect.void,
      );
    }
    return session.mcpExposure;
  }

  async #callMcpTool(
    session: TuiSession,
    name: string,
    args: Record<string, unknown>,
    gone: AbortSignal,
  ): Promise<unknown> {
    if (session.clientTools.some((tool) => tool.name === name)) {
      const { text, isError } = await session.clientCalls.call(
        (callId) => this.#push("client_tool.call", session.sessionId, { callId, name, arguments: args }),
        undefined,
        gone,
      );
      return { content: [{ type: "text", text }], ...(isError ? { isError: true } : {}) };
    }
    if (name === "show_media") {
      const mediaInput: ShowMediaInput = {
        kind: typeof args.kind === "string" ? args.kind : undefined,
        path: typeof args.path === "string" ? args.path : undefined,
        before: typeof args.before === "string" ? args.before : undefined,
        after: typeof args.after === "string" ? args.after : undefined,
        content: typeof args.content === "string" ? args.content : undefined,
        title: typeof args.title === "string" ? args.title : undefined,
        size: typeof args.size === "string" ? args.size : undefined,
        page: typeof args.page === "number" ? args.page : undefined,
        cwd: session.cwd,
        network: this.#modeOf(session) === "bypass",
      };
      const prepared = await prepareNativeMedia(mediaInput);
      return {
        content: [
          {
            type: "text",
            text: `${prepared.summary}\nPaste the marker below verbatim on its own line in your reply to render it inline:\n\n${prepared.markdown}`,
          },
        ],
      };
    }
    const early = session.earlyAnswers.get(toolCallKey(name, args));
    session.earlyAnswers.delete(toolCallKey(name, args));
    if (this.#userTools(session).some((tool) => tool.name === name)) {
      const { text, isError } =
        early && early !== "allowed" ? early : await this.#callUserTool(session, name, args, gone);
      return { content: [{ type: "text", text }], ...(isError ? { isError: true } : {}) };
    }
    if (name === "tool_search") {
      const query = typeof args.query === "string" ? args.query : "";
      await this.#fetchDeferredToolsForSession(session);
      const exposure = this.#ensureMcpExposure(session);
      const found = await Effect.runPromise(exposure.search(session.sessionId, query, { mode: "deferred-proxy" }));
      const budgeted = budgetToolSearchResults(found, MAX_PROXY_SCHEMA_BYTES);
      return {
        content: [
          {
            type: "text",
            text: JSON.stringify({
              tools: budgeted.tools,
              ...(budgeted.truncatedSchemas > 0
                ? { note: `${budgeted.truncatedSchemas} schema(s) omitted to stay within 8 KB budget; narrow query or call tool_call to see expected inputSchema on parameter error.` }
                : {}),
            }),
          },
        ],
      };
    }
    const targetName = name === "tool_call" && typeof args.name === "string" ? args.name : name;
    const targetArgs = name === "tool_call" ? (args.arguments ?? {}) : args;
    const dot = targetName.indexOf(".");
    if (dot <= 0) {
      throw new Error(`Invalid deferred MCP tool name '${targetName}' (expected <server>.<tool>)`);
    }
    const serverName = targetName.slice(0, dot);
    const listed = await this.listMcp({ sessionId: session.sessionId });
    const srv = listed.servers.find((s) => s.name === serverName && s.enabled && s.deferred);
    if (!srv) {
      throw new Error(`Deferred MCP server '${serverName}' is not enabled for this session`);
    }
    // The harness only sees its call to our server, which it may have been told to trust.
    const refusal = early === "allowed" ? null : await this.#askForDeferredTool(session, targetName, targetArgs, gone);
    if (refusal !== null) throw new Error(refusal);
    const client = this.#getOrCreateLazyMcpClient(srv, session.cwd);
    try {
      const rawResult = await client.callTool(targetName, targetArgs);
      const result = truncateMcpToolCallResult(
        rawResult,
        MAX_MCP_TOOL_CALL_RESULT_BYTES,
        NodePath.join(this.#paths.dataDir, "tmp"),
      );
      return result;
    } catch (callErr) {
      const code = callErr && typeof callErr === "object" && "code" in callErr ? (callErr as { code?: unknown }).code : undefined;
      const baseMsg = callErr instanceof Error ? callErr.message : String(callErr);
      const isParamErr =
        code === -32602 || /\b(?:invalid|missing|required|param|argument|schema|validation)\b/iu.test(baseMsg);
      const knownTool = isParamErr ? session.mcpToolList.find((t) => t.name === targetName) : undefined;
      const schemaHint =
        knownTool?.inputSchema !== undefined
          ? `\nExpected inputSchema: ${JSON.stringify(compactAdvertisedJsonSchema(knownTool.inputSchema))}`
          : "";
      return {
        isError: true,
        content: [{ type: "text", text: `${baseMsg}${schemaHint}` }],
      };
    }
  }

  /** Our tools that wait for the user. */
  #userTools(session: TuiSession) {
    if (!session.userPresent) return [];
    return session.driverKind === "cursor" || session.driverKind === "pi"
      ? [RUN_WITH_SECRET_TOOL, ASK_USER_TOOL]
      : [RUN_WITH_SECRET_TOOL];
  }

  #buildAdvertisedMcpTools(
    session: TuiSession,
    mode: "deferred" | "deferred-proxy",
  ): Array<AdvertisedMcpTool> {
    const tools: Array<AdvertisedMcpTool> = session.clientTools.map((tool) => ({
      ...tool,
      inputSchema: compactAdvertisedJsonSchema(tool.inputSchema),
    }));
    if (!session.headless && session.mediaEnabled) {
      tools.push({
        name: SHOW_MEDIA_TOOL_DEFINITION.name,
        description: SHOW_MEDIA_TOOL_DEFINITION.description,
        inputSchema: compactAdvertisedJsonSchema(SHOW_MEDIA_TOOL_DEFINITION.inputSchema),
      });
    }
    for (const tool of this.#userTools(session)) {
      tools.push({ ...tool, inputSchema: compactAdvertisedJsonSchema(tool.inputSchema) });
    }
    if (session.hasDeferredMcpServers) {
      const exposure = this.#ensureMcpExposure(session);
      tools.push(
        {
          name: "tool_search",
          description: "Search deferred MCP server tools by keyword.",
          inputSchema: compactAdvertisedJsonSchema({
            type: "object",
            properties: { query: { type: "string", description: "Keywords describing the tool needed" } },
            required: ["query"],
          }),
        },
        {
          name: "tool_call",
          description: "Invoke a deferred MCP tool returned by tool_search.",
          inputSchema: compactAdvertisedJsonSchema({
            type: "object",
            properties: {
              name: { type: "string", description: "Full tool name (<server>.<tool>)" },
              arguments: { type: "object", description: "Arguments for the tool" },
            },
            required: ["name"],
          }),
        },
      );
      if (mode === "deferred") {
        for (const t of session.mcpToolList) {
          if (exposure.isListed(session.sessionId, t.name, mode)) {
            tools.push({
              name: t.name,
              description: t.description,
              inputSchema: compactAdvertisedJsonSchema(t.inputSchema),
            });
          }
        }
      }
    }
    return tools;
  }

  inspectSessionContext(sessionId: string) {
    const session = this.#sessions.get(sessionId);
    if (!session) throw new Error(`Unknown session: ${sessionId}`);
    const advertised = this.#buildAdvertisedMcpTools(session, "deferred-proxy");
    return {
      sessionId: session.sessionId,
      driver: session.driverKind,
      nativeThreadId: session.providerThread?.nativeThreadRef?.nativeId ?? null,
      headless: session.headless,
      mediaEnabled: session.mediaEnabled,
      rules: {
        channel: ruleChannel(session.driverKind),
        applied: session.rules?.applied.map((rule) => rule.id) ?? [],
        skipped: session.rules?.skipped ?? [],
        bytes: session.rules?.bytes ?? 0,
      },
      mcpRegistered: session.mcpRegistered,
      hasDeferredMcpServers: session.hasDeferredMcpServers,
      mcpAdvertisedTools: advertised.map((t) => ({
        name: t.name,
        bytes: Buffer.byteLength(JSON.stringify(t), "utf8"),
      })),
      mcpAdvertisedTotalBytes: Buffer.byteLength(JSON.stringify(advertised), "utf8"),
      disabledSkills: session.lastDisabledSkills,
      disabledAgentMcpServers: session.lastDisabledAgentMcpServers,
      directMcpServers: session.lastDirectMcpServers,
      turnsSent: session.contextAuditTurns,
      compactionMode: this.#compactionMode(session),
      backgroundCompactionEnabled: session.backgroundCompactionEnabled,
      autoCompactPercent: session.autoCompactPercent,
      ...(session.driverKind === "claudeAgent"
        ? { claudeNativeSettings: buildClaudeFlagSettings(this.#claudeNativeSettingsFor(session)) }
        : {}),
      ...(session.driverKind === "codex"
        ? { codexNativeCompaction: this.#codexNativeCompactionFor(session) }
        : {}),
    };
  }

  async #syncMcpProviderSession(session: TuiSession, providerSessionId: string): Promise<void> {
    const listed = await this.listMcp({ sessionId: session.sessionId });
    // A lean harness starts without the servers and skills that would have to be switched off here.
    const lean = leanLaunch(session) !== null;
    const offered = session.inheritMcp
      ? listed.servers
      : listed.servers.map((s) => ({ ...s, enabled: false, deferred: false }));
    // Servers already configured natively in the active harness run natively in that harness
    // unless disabled or explicitly marked `deferred` by the user; do not duplicate or proxy them.
    const isNativeToSession = (s: McpServerRecord): boolean =>
      Boolean(s.nativeDrivers?.includes(session.driverKind));
    const directServers: Array<ResolvedMcpServer> = offered
      .filter((s) => s.enabled && !s.deferred && !isNativeToSession(s))
      .map((s) => {
        const tr =
          s.transport.type === "stdio"
            ? {
                type: "stdio" as const,
                command: s.transport.command,
                args: [...s.transport.args],
                env: Object.entries(s.transport.env ?? {}).map(([name, value]) => ({
                  name,
                  value,
                  valueRedacted: false,
                })),
              }
            : {
                type: "http" as const,
                url: s.transport.url,
                headers: Object.entries(s.transport.headers ?? {}).map(([name, value]) => ({
                  name,
                  value,
                  valueRedacted: false,
                })),
              };
        return { name: s.name as ResolvedMcpServer["name"], transport: tr as unknown as ResolvedMcpServer["transport"] };
      });
    // Suppress only explicitly disabled or opt-in deferred agent-configured MCP servers.
    const disabledAgentMcpServers = (lean && !session.inheritMcp ? [] : offered)
      .filter((s) => (!s.enabled || s.deferred) && s.sources.some((src) => src !== "eixo" && !src.startsWith("auto:")))
      .map((s) => s.name)
      .sort();
    const deferredFingerprint = offered
      .filter((s) => s.enabled && s.deferred)
      .map((s) => s.name)
      .sort();
    const disabledSkills = session.inheritSkills
      ? resolveDisabledSkills(this.#paths.configDir, session.cwd)
      : lean
        ? []
        : listMergedSkills(session.cwd, session.cachedSkills).map((s) => s.name);
    session.hasDeferredMcpServers = deferredFingerprint.length > 0;
    session.lastDisabledSkills = disabledSkills;
    session.lastDisabledAgentMcpServers = disabledAgentMcpServers;
    session.lastDirectMcpServers = directServers.map((s) => s.name);

    const hasLocalMcpTools =
      (!session.headless && session.mediaEnabled) ||
      session.hasDeferredMcpServers ||
      session.userPresent ||
      session.clientTools.length > 0;
    const shouldRegisterMcp =
      hasLocalMcpTools ||
      directServers.length > 0 ||
      disabledSkills.length > 0 ||
      disabledAgentMcpServers.length > 0;
    session.mcpRegistered = shouldRegisterMcp;

    if (!shouldRegisterMcp) {
      session.mcpProviderSessionId = null;
      await this.#runtime
        .runPromise(
          Effect.gen(function* () {
            const mcpSessions = yield* McpProviderSessions.McpProviderSessions;
            yield* mcpSessions.clear(session.threadId);
          }).pipe(Effect.ignore),
        )
        .catch(() => {});
      return;
    }

    const endpoint = await this.#mcpEndpoint.url();
    const fingerprint = NodeCrypto.createHash("sha256")
      .update(
        JSON.stringify({
          mediaEnabled: !session.headless && session.mediaEnabled,
          ...(session.userPresent ? { userPresent: true } : {}),
          directServers,
          disabledAgentMcpServers,
          deferredFingerprint,
          disabledSkills,
          ...(session.clientTools.length > 0 ? { clientTools: session.clientTools } : {}),
        }),
      )
      .digest("hex")
      .slice(0, 16);

    session.mcpProviderSessionId = providerSessionId;
    await this.#runtime.runPromise(
      Effect.gen(function* () {
        const envSvc = yield* ServerEnvironment.ServerEnvironmentIdentity;
        const environmentId = yield* envSvc.getEnvironmentId;
        const mcpSessions = yield* McpProviderSessions.McpProviderSessions;
        yield* mcpSessions.set({
          environmentId,
          threadId: session.threadId,
          providerSessionId,
          providerInstanceId: session.instanceId,
          endpoint,
          authorizationHeader: `Bearer ${session.mcpToken}`,
          browserToolsAvailable: false,
          tools: {
            servers: directServers,
            disabledSkills,
            ...(disabledAgentMcpServers.length > 0 ? { disabledAgentMcpServers } : {}),
            fingerprint,
          },
        });
      }),
    );
  }

  /** Opens the harness and its native thread once, however many callers are waiting for it. */
  #ensureReady(session: TuiSession): Promise<ReadySession> {
    if (session.opening) return session.opening;
    const opening = this.#openRuntimeAndThread(session).finally(() => {
      if (session.opening === opening) session.opening = null;
    });
    session.opening = opening;
    return opening;
  }

  /** Starts the harness while the user is still typing, so that the prompt does not have to wait for it. */
  async warmSession(params: { sessionId: string }) {
    const session = this.#sessions.get(params.sessionId);
    if (!session || session.activeRuntime || this.#isBusy(session)) return { ok: true };
    // The prompt tries again, and says what is wrong.
    return { ok: await this.#ensureReady(session).then(() => true, () => false) };
  }

  async #openRuntimeAndThread(session: TuiSession): Promise<ReadySession> {
    // Opened once and never spoken to: the harness kept nothing that it could go on with.
    if (session.activeRuntime === null && !hasSpoken(session)) session.providerThread = null;
    const wasReaped = session.activeRuntime === null && session.providerThread !== null;
    const entry = await this.#openOrReuseRuntime(session);
    if (!this.#isBusy(session)) {
      // Opened for a fork or a rewind: no turn will end and start the idle timer.
      session.lastActivityMs = Date.now();
      this.#scheduleIdleReap(session);
    }
    const existing = session.providerThread;
    if (existing && !wasReaped && existing.providerSessionId === entry.runtime.providerSessionId) {
      return { entry, wasReaped, replaced: false };
    }
    const target = {
      threadId: session.threadId,
      modelSelection: session.modelSelection,
      runtimePolicy: this.#policyFor(session),
    };
    let thread: OrchestrationV2ProviderThread;
    let replaced = false;
    if (existing) {
      try {
        thread = await this.#runtime.runPromise(entry.runtime.resumeThread({ ...target, providerThread: existing }));
      } catch (err) {
        const reason = err instanceof Error ? err.message : String(err);
        const context = knownConversation(session);
        if (!context && session.hadPriorTurns) {
          throw new Error(
            `Could not reopen this conversation: ${reason}. Run /fork to continue from the saved transcript.`,
          );
        }
        console.error(`[eixo daemon] ${session.sessionId}: native resume failed, continuing in a new thread:`, err);
        thread = await this.#runtime.runPromise(
          entry.runtime.ensureThread({ ...target, existingProviderThread: existing }),
        );
        session.handoffContext ??= context;
        replaced = true;
      }
    } else {
      thread = await this.#runtime.runPromise(entry.runtime.ensureThread(target));
    }
    if (session.activeRuntime !== entry) throw new Error(STOPPED_WHILE_OPENING);
    if (replaced) {
      session.providerTurns = [];
      session.turnStarts = [];
      session.clientInstructionsAt = null;
      session.toldMode = null;
      session.awaitsCompaction = false;
    }
    if (session.driverKind === "claudeAgent") {
      session.claudeCustomCompactWindowApplied =
        claudeAutoCompactWindowTokens(this.#claudeNativeSettingsFor(session)) !== undefined;
      session.claudeCompactionDirty = false;
    }
    this.#setProviderThread(session, thread);
    this.#applyNativeTitle(session, thread.nativeMetadata?.title);
    return { entry, wasReaped, replaced };
  }

  #setProviderThread(session: TuiSession, thread: OrchestrationV2ProviderThread): void {
    session.providerThread = thread;
    session.appThread = { ...session.appThread, activeProviderThreadId: thread.id } as OrchestrationV2AppThread;
  }

  async #attachSharedRuntime(session: TuiSession, shared: ActiveRuntimeEntry): Promise<ActiveRuntimeEntry> {
    // Attach before the first await, or another session leaving would close it under us.
    shared.attachedSessions.add(session.sessionId);
    shared.lastActivityMs = Date.now();
    session.activeRuntime = shared;
    session.harnessState = "warm";
    await this.#syncMcpProviderSession(session, shared.runtime.providerSessionId);
    this.#emitSessionStatus(session);
    return shared;
  }

  async #openOrReuseRuntime(session: TuiSession): Promise<ActiveRuntimeEntry> {
    const attempt = session.openAttempt;
    const isWanted = () =>
      !this.#disposed && session.openAttempt === attempt && this.#sessions.get(session.sessionId) === session;
    // A harness that is still shutting down may hold the native thread.
    await session.closing;
    if (session.activeRuntime) return session.activeRuntime;
    session.rules ??= this.#takeRules(session);

    const instance = await this.#ensureInstance(session.driverKind, session.acpAgentId);
    const caps = await this.#runtime.runPromise(
      instance.orchestrationAdapter.getCapabilities().pipe(Effect.orElseSucceed(() => null)),
    );
    const shareRuntime = Boolean(
      session.driverKind === "codex" && caps?.sessions?.supportsMultipleProviderThreadsPerSession,
    );

    if (shareRuntime) {
      const shared =
        this.#sharedRuntimes.get(session.driverKind) ??
        (await this.#openingSharedRuntimes.get(session.driverKind)?.catch(() => undefined));
      if (!isWanted()) throw new Error(STOPPED_WHILE_OPENING);
      if (shared && !shared.releasing) return this.#attachSharedRuntime(session, shared);
    }

    const openFn = async () => {
      const providerSessionId = ProviderSessionId.make(
        `psess:${shareRuntime ? `shared-${session.driverKind}` : session.sessionId}-${NodeCrypto.randomUUID().slice(0, 6)}`,
      );
      await this.#syncMcpProviderSession(session, providerSessionId);
      const scope = await this.#runtime.runPromise(Scope.make());
      let runtime: ProviderAdapter.ProviderAdapterSessionRuntime;
      try {
        const launch = this.#launchFor(session);
        const opener = launch
          ? await this.#ensureInstance(session.driverKind, session.acpAgentId, { launch })
          : instance;
        runtime = await this.#runtime.runPromise(
          opener.orchestrationAdapter
            .openSession({
              threadId: session.threadId,
              providerSessionId,
              modelSelection: session.modelSelection,
              runtimePolicy: this.#policyFor(session),
              // For Claude, pass false to the upstream adapter so it never disables Claude's native
              // `precomputeCompactionEnabled` or runs fork-compaction; makeClaudeQueryRunnerLayer
              // configures Claude's own native settings directly.
              backgroundCompaction: Effect.sync(() =>
                session.driverKind === "claudeAgent" ? false : session.backgroundCompactionEnabled,
              ),
              ...(session.providerThread?.nativeThreadRef?.nativeId
                ? { initialNativeThreadId: session.providerThread.nativeThreadRef.nativeId }
                : {}),
            })
            .pipe(Scope.provide(scope)),
        );
      } catch (err) {
        await this.#runtime.runPromise(Scope.close(scope, Exit.void)).catch(() => {});
        throw err;
      }

      const entry: ActiveRuntimeEntry = {
        driverKind: session.driverKind,
        shared: shareRuntime,
        scope,
        runtime,
        eventFiber: null,
        attachedSessions: new Set([session.sessionId]),
        unloading: 0,
        releasing: false,
        lastActivityMs: Date.now(),
      };

      if (shareRuntime) {
        this.#sharedRuntimes.set(session.driverKind, entry);
      }
      this.#startEventPump(entry);
      return entry;
    };

    const p = openFn();
    if (shareRuntime) {
      this.#openingSharedRuntimes.set(session.driverKind, p);
    }
    try {
      const entry = await p;
      if (entry.releasing) {
        throw new Error("The harness exited while it was opening.");
      }
      if (!isWanted()) {
        // Unless it is a shared one that the session joined again meanwhile.
        if (session.activeRuntime !== entry) await this.#detachRuntime(session, entry, null);
        throw new Error(STOPPED_WHILE_OPENING);
      }
      session.activeRuntime = entry;
      session.harnessState = "warm";
      this.#emitSessionStatus(session);
      return entry;
    } finally {
      if (shareRuntime && this.#openingSharedRuntimes.get(session.driverKind) === p) {
        this.#openingSharedRuntimes.delete(session.driverKind);
      }
    }
  }

  #applyTokenUsage(
    session: TuiSession,
    incoming: TokenUsageInput,
    opts?: { readonly forceEmit?: boolean },
  ): void {
    const autoCompactThreshold = incoming.autoCompactThreshold ?? session.harnessCompactPoint;
    const res = normalizeTokenUsage(
      autoCompactThreshold === undefined ? incoming : { ...incoming, autoCompactThreshold },
      session.lastTokenUsage,
    );
    if (!res) return;
    // A harness can tell the size after a compaction only with the next turn, so a lower one counts too.
    const { usedTokens } = res.next;
    if (!session.autoCompacting && usedTokens > 0 && (session.compactFloor === "measure" || usedTokens < session.compactFloor)) {
      session.compactFloor = usedTokens;
    }
    const prevWindow = session.lastTokenUsage?.contextWindow;
    session.lastTokenUsage = { ...res.next };
    session.turnLastTokenUsage = { ...res.next };
    this.#modelSizes.set(`${session.driverKind}:${session.modelSelection.model}`, res.next);
    if (
      session.driverKind === "claudeAgent" &&
      res.next.contextWindow &&
      res.next.contextWindow !== prevWindow &&
      (session.autoCompactPercent !== null || session.autoCompactTokens !== null)
    ) {
      void this.#syncClaudeNativeSettings(session);
    }
    if (!res.changed && !opts?.forceEmit) return;
    this.#push("usage.updated", session.sessionId, {
      tokenUsage: {
        ...incoming,
        ...res.next,
      },
      sessionUsage: { ...session.sessionUsage },
      quotaPill: this.#quotaPillForSession(session),
    });
  }

  #accumulateTurnUsage(session: TuiSession): void {
    const tu = session.turnLastTokenUsage;
    session.turnLastTokenUsage = null;
    if (!tu) return;
    const inputTokens = tu.inputTokens ?? 0;
    const cachedInputTokens = Math.min(tu.cachedInputTokens ?? 0, inputTokens);
    const uncachedInputTokens = Math.max(0, inputTokens - cachedInputTokens);
    const outputTokens = tu.outputTokens ?? 0;
    const reasoningOutputTokens = tu.reasoningOutputTokens ?? 0;
    if (inputTokens === 0 && outputTokens === 0) return;

    session.sessionUsage.turns += 1;
    session.sessionUsage.inputTokens += inputTokens;
    session.sessionUsage.cachedInputTokens += cachedInputTokens;
    session.sessionUsage.outputTokens += outputTokens;
    session.sessionUsage.reasoningOutputTokens += reasoningOutputTokens;

    const table = loadPricingTable(this.#paths.runtimeDir);
    const speed =
      session.preferredSpeed === "ultrafast"
        ? "ultrafast"
        : session.preferredSpeed === "fast"
          ? "fast"
          : "standard";
    const priced = priceUsageWithCacheSavings(table, {
      model: session.modelSelection.model,
      totals: {
        uncachedInputTokens,
        cachedInputTokens,
        cacheCreationTokens: 0,
        outputTokens,
        reasoningTokens: reasoningOutputTokens,
      },
      speed,
      modelCalls: 1,
      reportedCostUsd: null,
    });
    if (priced.costSource !== "unpriced") {
      session.sessionUsage.pricedTurns += 1;
      session.sessionUsage.estimatedCostUsd += priced.costUsd;
      if (priced.cacheSavingsUsd !== null && Number.isFinite(priced.cacheSavingsUsd)) {
        session.sessionUsage.cacheSavingsUsd += priced.cacheSavingsUsd;
      }
      if (Number.isFinite(priced.speedPremiumUsd)) {
        session.sessionUsage.speedPremiumUsd += priced.speedPremiumUsd;
      }
    }
    this.#push("usage.updated", session.sessionId, {
      tokenUsage: session.lastTokenUsage ? { ...session.lastTokenUsage } : null,
      sessionUsage: { ...session.sessionUsage },
      quotaPill: this.#quotaPillForSession(session),
    });
  }

  /** Which session an event belongs to; harnesses identify it in different ways, or not at all. */
  #sessionForEvent(
    entry: ActiveRuntimeEntry,
    event: ProviderAdapter.ProviderAdapterEvent,
  ): TuiSession | undefined {
    if ("threadId" in event && event.threadId) {
      for (const s of this.#sessions.values()) {
        if (s.threadId === event.threadId || s.subagentByChildThread.has(event.threadId)) return s;
      }
    }
    if ("providerThread" in event && event.providerThread) {
      const pt = event.providerThread;
      for (const s of this.#sessions.values()) {
        if (
          s.providerThread?.id === pt.id ||
          (pt.appThreadId !== null &&
            (s.threadId === pt.appThreadId || s.subagentByChildThread.has(pt.appThreadId)))
        ) {
          return s;
        }
      }
    }
    if ("providerThreadId" in event && event.providerThreadId) {
      for (const s of this.#sessions.values()) {
        if (s.providerThread?.id === event.providerThreadId) return s;
      }
    }
    if ("providerTurnId" in event && event.providerTurnId) {
      for (const s of this.#sessions.values()) {
        if (s.activeProviderTurnId === event.providerTurnId) return s;
      }
    }
    if ("itemId" in event && event.itemId) {
      for (const s of this.#sessions.values()) {
        if (s.itemDetailCache.has(event.itemId)) return s;
      }
    }
    if ("turnItem" in event && event.turnItem) {
      for (const s of this.#sessions.values()) {
        if (s.threadId === event.turnItem.threadId || s.subagentByChildThread.has(event.turnItem.threadId)) {
          return s;
        }
      }
    }
    if ("message" in event && event.message) {
      for (const s of this.#sessions.values()) {
        if (s.threadId === event.message.threadId || s.subagentByChildThread.has(event.message.threadId)) {
          return s;
        }
      }
    }
    if ("subagent" in event && event.subagent) {
      for (const s of this.#sessions.values()) {
        if (
          s.threadId === event.subagent.threadId ||
          s.subagentByChildThread.has(event.subagent.threadId)
        ) {
          return s;
        }
      }
    }
    if ("runtimeRequest" in event && event.runtimeRequest) {
      const rr = event.runtimeRequest;
      for (const s of this.#sessions.values()) {
        if (s.pendingRequests.has(rr.id) || (rr.providerTurnId && s.activeProviderTurnId === rr.providerTurnId)) {
          return s;
        }
      }
    }
    if ("plan" in event && event.plan) {
      for (const s of this.#sessions.values()) {
        if (s.threadId === event.plan.threadId) return s;
      }
    }
    if (entry.attachedSessions.size === 1) {
      const only = entry.attachedSessions.values().next().value;
      return only ? this.#sessions.get(only) : undefined;
    }
    return undefined;
  }

  #startEventPump(entry: ActiveRuntimeEntry): void {
    const push = this.#push;
    const self = this;
    const emittedTextByKey = new Map<string, string>();
    const pruneEmittedText = (sid: string) => {
      const assistantPrefix = `assistant:${sid}:`;
      const reasoningPrefix = `reasoning:${sid}:`;
      for (const key of emittedTextByKey.keys()) {
        if (key.startsWith(assistantPrefix) || key.startsWith(reasoningPrefix)) {
          emittedTextByKey.delete(key);
        }
      }
    };
    entry.pruneEmittedText = pruneEmittedText;
    const program = Effect.scoped(
      Effect.gen(function* () {
        const coalescer = yield* makeProviderTextDeltaCoalescer({
          flushIntervalMs: TEXT_COALESCE_MS,
          emit: (update) =>
            Effect.sync(() => {
              const kind = update.turnId.startsWith("reasoning:") ? "reasoning" : "assistant";
              const sessionId = update.turnId.slice(kind.length + 1);
              const emitKey = `${kind}:${sessionId}:${update.itemId}`;
              const prev = emittedTextByKey.get(emitKey) ?? "";
              const delta = update.text.startsWith(prev)
                ? update.text.slice(prev.length)
                : update.text;
              if (update.completed) {
                emittedTextByKey.delete(emitKey);
              } else {
                emittedTextByKey.set(emitKey, update.text);
              }
              const s = self.#sessions.get(sessionId);
              const seq = s?.timelineSeqByItem.get(update.itemId);
              push(update.completed ? `${kind}.completed` : `${kind}.delta`, sessionId, {
                itemId: update.itemId,
                delta,
                ...(update.completed ? { text: update.text } : {}),
                completed: update.completed,
                ...(kind === "reasoning" ? { summary: thoughtSummaryLine(update.text) } : {}),
                ...(seq !== undefined ? { seq } : {}),
              });
              if (kind === "assistant" && update.completed && update.text.includes("![")) {
                const s = self.#sessions.get(sessionId);
                if (s) {
                  void self.#runtime
                    .runPromise(readMessageMediaSizes(update.text, s.cwd).pipe(Effect.orElseSucceed(() => undefined)))
                    .then((mediaSizes) => {
                      if (mediaSizes) {
                        push("media.sizes", sessionId, { itemId: update.itemId, mediaSizes });
                      }
                    });
                }
              }
            }),
        });

        const handleEvent = (event: ProviderAdapter.ProviderAdapterEvent) =>
          Effect.suspend(() => {
            entry.lastActivityMs = Date.now();
            const session = self.#sessionForEvent(entry, event);
            if (!session) return Effect.void;
            session.lastActivityMs = Date.now();

            switch (event.type) {
              case "app_thread.created": {
                if (event.appThread.id === session.threadId) {
                  self.#applyNativeTitle(session, event.appThread.title);
                }
                return Effect.void;
              }
              case "provider_thread.updated": {
                if (
                  event.providerThread.appThreadId !== null &&
                  event.providerThread.appThreadId !== session.threadId
                ) {
                  // Child subagent provider thread update — never clobber the parent session's providerThread.
                  return Effect.void;
                }
                session.providerThread = event.providerThread;
                session.appThread = {
                  ...session.appThread,
                  activeProviderThreadId: event.providerThread.id,
                } as OrchestrationV2AppThread;
                const { changed: bgChanged } = self.#syncBackgroundTasks(
                  session,
                  event.providerThread.pendingBackgroundTasks as ReadonlyArray<Record<string, unknown>> | undefined,
                );
                push("provider_thread.updated", session.sessionId, {
                  providerThreadId: event.providerThread.id,
                  nativeThreadId: event.providerThread.nativeThreadRef?.nativeId ?? null,
                  pendingBackgroundTasks: session.pendingBackgroundTaskCount,
                  backgroundTasks: session.backgroundTasks,
                });
                if (bgChanged) {
                  self.#emitBackgroundTasks(session);
                  self.#emitSessionStatus(session);
                }
                if (event.providerThread.contextUsage) {
                  self.#applyTokenUsage(session, event.providerThread.contextUsage);
                }
                self.#applyNativeTitle(session, event.providerThread.nativeMetadata?.title);
                return Effect.void;
              }
              case "turn_item.updated":
                return self.#onTurnItem(session, event, coalescer);
              case "message.updated": {
                const msg = event.message;
                if (msg.threadId !== session.threadId) {
                  self.#subagents.onMessage(session, msg);
                }
                return Effect.void;
              }
              case "command_output.delta": {
                if (event.threadId !== session.threadId) {
                  self.#subagents.onCommandDelta(session, event.threadId, event.itemId, event.chunk, event.replace === true);
                  return Effect.void;
                }
                self.#appendCommandOutput(
                  session.sessionId,
                  event.itemId,
                  event.chunk,
                  event.replace === true,
                );
                return Effect.void;
              }
              case "background_work.updated": {
                const rawTasks = session.providerThread?.pendingBackgroundTasks as
                  | ReadonlyArray<Record<string, unknown>>
                  | undefined;
                if (!event.pending && (!rawTasks || rawTasks.length === 0)) {
                  const { changed } = self.#syncBackgroundTasks(session, []);
                  if (changed) {
                    self.#emitBackgroundTasks(session);
                    self.#emitSessionStatus(session);
                  }
                } else if (rawTasks) {
                  const { changed } = self.#syncBackgroundTasks(session, rawTasks);
                  if (changed) {
                    self.#emitBackgroundTasks(session);
                    self.#emitSessionStatus(session);
                  }
                }
                return Effect.void;
              }
              case "background_work.lost": {
                const lostIds = new Set(
                  (event.tasks ?? []).map((t) => t.taskId).filter((id): id is string => typeof id === "string"),
                );
                const remaining = (session.providerThread?.pendingBackgroundTasks ?? []).filter(
                  (t) => !lostIds.has(t.taskId),
                );
                const { changed } = self.#syncBackgroundTasks(
                  session,
                  remaining as ReadonlyArray<Record<string, unknown>>,
                  "lost",
                );
                if (changed) {
                  self.#emitBackgroundTasks(session);
                  self.#emitSessionStatus(session);
                }
                return Effect.void;
              }
              case "runtime_request.updated": {
                const req = event.runtimeRequest;
                if (req.status === "pending") {
                  session.pendingRequests.add(req.id);
                  const rawReq = req as unknown as Record<string, unknown>;
                  setBoundedMap(session.pendingRuntimeRequests, req.id, rawReq, MAX_PENDING_REQUESTS);
                  self.#receiveRequest(session, req.id);
                } else {
                  self.#forgetRequest(session, req.id);
                  if (!session.silentRequests.delete(req.id)) {
                    push("runtime_request.updated", session.sessionId, { request: req });
                  }
                }
                return Effect.void;
              }
              case "subagent.updated": {
                const { snap, rec } = self.#subagents.upsert(session, event.subagent);
                push("subagent.updated", session.sessionId, {
                  subagent: {
                    ...event.subagent,
                    ...snap,
                  },
                });
                self.#subagents.scheduleFlush(session, rec, rec.status !== "running");
                return Effect.void;
              }
              case "plan.updated": {
                push("plan.updated", session.sessionId, { plan: event.plan });
                if ("steps" in event.plan && Array.isArray(event.plan.steps)) {
                  if (event.plan.status === "superseded") {
                    session.supersededPlanIds.add(event.plan.id);
                    self.#emitTodosUpdate(session, event.plan.id, null, []);
                  } else {
                    session.supersededPlanIds.delete(event.plan.id);
                    const steps: ReadonlyArray<TodoStepSnapshot> = event.plan.steps.map((s) => ({
                      id: s.id,
                      text: s.text,
                      status: s.status,
                    }));
                    const explanation =
                      "explanation" in event.plan && typeof event.plan.explanation === "string"
                        ? event.plan.explanation
                        : null;
                    self.#emitTodosUpdate(session, event.plan.id, explanation, steps);
                  }
                }
                return Effect.void;
              }
              case "prompt_suggestion.updated": {
                push("prompt_suggestion.updated", session.sessionId, { text: event.text });
                return Effect.void;
              }
              case "steer.updated": {
                if (event.status !== "cancelled" && !session.timelineSeqByItem.has(event.messageId)) {
                  session.nextTimelineSeq += 1;
                  session.timelineSeqByItem.set(event.messageId, session.nextTimelineSeq);
                }
                const seq = session.timelineSeqByItem.get(event.messageId);
                if (event.status === "completed") {
                  session.turnFoldEntries.push({ kind: "steer" });
                  if (session.turnFoldEntries.length > MAX_TURN_ITEMS) {
                    session.turnFoldEntries.splice(0, session.turnFoldEntries.length - MAX_TURN_ITEMS);
                  }
                }
                const steerText = session.steerTexts.get(event.messageId);
                push("steer.updated", session.sessionId, {
                  messageId: event.messageId,
                  status: event.status,
                  ...(steerText !== undefined ? { text: steerText } : {}),
                  ...(event.atPromptStart ? { atPromptStart: true } : {}),
                  ...(seq !== undefined ? { seq } : {}),
                });
                return Effect.void;
              }
              case "provider_turn.updated":
                return self.#onProviderTurn(session, event);
              case "turn.terminal":
                return self.#onTurnTerminal(session, event, coalescer).pipe(
                  Effect.ensuring(Effect.sync(() => pruneEmittedText(session.sessionId))),
                );
              default:
                return Effect.void;
            }
          }).pipe(
            // One bad event must not end the stream, which would count as a lost harness.
            Effect.catchDefect((err) =>
              Effect.sync(() => console.error(`[eixo daemon] event handler error (${event.type}):`, err)),
            ),
          );

        const stream = entry.runtime.subscribeEvents
          ? (yield* entry.runtime.subscribeEvents()).events
          : entry.runtime.events;

        const exit = yield* Effect.exit(stream.pipe(Stream.runForEach(handleEvent)));
        self.#handleRuntimeLost(
          entry,
          Exit.isFailure(exit) ? Cause.squash(exit.cause) : "The harness stopped sending events.",
        );
      }),
    );

    const fiber = this.#runtime.runFork(program);
    entry.eventFiber = fiber;
  }

  /** An item of the running turn changed: text, a tool call, a request or a list. */
  #onTurnItem(
    session: TuiSession,
    event: Extract<ProviderAdapter.ProviderAdapterEvent, { readonly type: "turn_item.updated" }>,
    coalescer: ProviderTextDeltaCoalescer,
  ): Effect.Effect<void> {
    const item = event.turnItem;
    if (item.threadId !== session.threadId) {
      this.#subagents.onTurnItem(session, item);
      return Effect.void;
    }
    if (item.type === "subagent" && item.subagentId) {
      this.#subagents.registerFromTurnItem(session, item);
    }
    session.itemDetailCache.set(item.id, item);
    if (item.type === "assistant_message") {
      const prev = session.lastAssistantTextByItem.get(item.id) ?? "";
      const next = item.text ?? "";
      if (item.status === "running") {
        if (next.length > prev.length) {
          if (!session.timelineSeqByItem.has(item.id)) {
            session.nextTimelineSeq += 1;
            session.timelineSeqByItem.set(item.id, session.nextTimelineSeq);
          }
          session.lastAssistantTextByItem.set(item.id, next);
          if (next.trim().length > 0 && this.#promoteDetachedTurnCommands(session, null, true)) {
            this.#emitBackgroundTasks(session);
          }
          return coalescer.append({
            turnId: `assistant:${session.sessionId}`,
            itemId: item.id,
            delta: next.slice(prev.length),
          });
        }
        return Effect.void;
      }
      session.lastAssistantTextByItem.delete(item.id);
      if (next.length > 0 && !session.timelineSeqByItem.has(item.id)) {
        session.nextTimelineSeq += 1;
        session.timelineSeqByItem.set(item.id, session.nextTimelineSeq);
      }
      if (!session.completedAssistantIds.has(item.id)) {
        session.completedAssistantIds.add(item.id);
        session.turnFoldEntries.push(toTurnFoldEntry(item));
        if (session.turnFoldEntries.length > MAX_TURN_ITEMS) {
          session.turnFoldEntries.splice(0, session.turnFoldEntries.length - MAX_TURN_ITEMS);
        }
        if (next.trim()) {
          pushTranscriptEntry(session.transcriptSummary, "assistant", next.trim());
        }
      }
      return coalescer
        .complete({
          turnId: `assistant:${session.sessionId}`,
          itemId: item.id,
          finalText: next,
          emitEmpty: next.length > 0,
        })
        .pipe(Effect.asVoid);
    }
    if (item.type === "approval_request") {
      const detail: Record<string, unknown> = {
        requestKind: item.requestKind,
        ...(item.nativeItemRef?.nativeId ? { nativeItemId: item.nativeItemRef.nativeId } : {}),
        ...(item.prompt !== undefined ? { prompt: item.prompt } : {}),
        ...(item.reason !== undefined ? { reason: item.reason } : {}),
        ...(item.appName !== undefined ? { appName: item.appName } : {}),
        ...(item.options !== undefined ? { options: item.options } : {}),
        ...(item.fullAccessOverride !== undefined ? { fullAccessOverride: item.fullAccessOverride } : {}),
      };
      setBoundedMap(session.pendingRequestDetails, item.requestId, detail, MAX_PENDING_REQUESTS);
      this.#receiveRequest(session, item.requestId);
      return Effect.void;
    }
    if (item.type === "user_input_request") {
      const detail: Record<string, unknown> = {
        questions: item.questions,
      };
      setBoundedMap(session.pendingRequestDetails, item.requestId, detail, MAX_PENDING_REQUESTS);
      this.#receiveRequest(session, item.requestId);
      return Effect.void;
    }
    if (item.type === "user_message") {
      return Effect.void;
    }
    if (item.type === "todo_list") {
      if (session.supersededPlanIds.has(item.planId)) {
        return Effect.void;
      }
      const steps: ReadonlyArray<TodoStepSnapshot> = item.steps.map((s) => ({
        id: s.id,
        text: s.text,
        status: s.status,
      }));
      this.#emitTodosUpdate(session, item.planId, item.explanation ?? null, steps);
      return Effect.void;
    }
    if (item.type === "reasoning") {
      const isNewReasoning = !session.timelineSeqByItem.has(item.id);
      if (isNewReasoning) {
        session.nextTimelineSeq += 1;
        session.timelineSeqByItem.set(item.id, session.nextTimelineSeq);
        session.turnStepPhase += 1;
        if (this.#promoteDetachedTurnCommands(session, null, false)) {
          this.#emitBackgroundTasks(session);
        }
      }
      const prev = session.lastReasoningTextByItem.get(item.id) ?? "";
      const next = item.text ?? "";
      if (item.status === "running") {
        if (next.length > prev.length) {
          session.lastReasoningTextByItem.set(item.id, next);
          return coalescer.append({
            turnId: `reasoning:${session.sessionId}`,
            itemId: item.id,
            delta: next.slice(prev.length),
          });
        }
        return Effect.void;
      }
      session.lastReasoningTextByItem.delete(item.id);
      return coalescer
        .complete({
          turnId: `reasoning:${session.sessionId}`,
          itemId: item.id,
          finalText: next,
          emitEmpty: next.length > 0,
        })
        .pipe(Effect.asVoid);
    }
    if (item.type === "command_execution") {
      if (!session.commandStepPhaseByItem.has(item.id)) {
        session.commandStepPhaseByItem.set(item.id, session.turnStepPhase);
      }
      if (item.status !== "running") {
        this.#commandOutput.finish(session.sessionId, item.id);
        if (this.#goesOnInBackground(session, item) || this.#removeMidTurnBgCommand(session, item.id)) {
          const { changed: bgChanged } = this.#syncBackgroundTasks(
            session,
            session.providerThread?.pendingBackgroundTasks as
              | ReadonlyArray<Record<string, unknown>>
              | undefined,
          );
          if (bgChanged) {
            this.#emitBackgroundTasks(session);
          }
        }
      } else {
        const detected = detectBackgroundCommandTask(item, this.#commandOutput.textOf(session.sessionId, item.id));
        if (detected) {
          const prevEntry = session.midTurnBgCommands.get(detected.taskId);
          session.midTurnBgCommands.set(detected.taskId, detected);
          if (!prevEntry) {
            const { changed: bgChanged } = this.#syncBackgroundTasks(
              session,
              session.providerThread?.pendingBackgroundTasks as
                | ReadonlyArray<Record<string, unknown>>
                | undefined,
            );
            if (bgChanged) {
              this.#emitBackgroundTasks(session);
            }
          }
        } else if (session.driverKind === "antigravity") {
          const cmd = typeof item.input === "string" && item.input.trim() ? item.input.trim() : null;
          const nowMs = Date.now();
          const lastProbe = session.lastBgLogProbeByItem.get(item.id) ?? 0;
          const shouldProbe = cmd !== null && nowMs - lastProbe >= AGY_BG_LOG_PROBE_THROTTLE_MS;
          if (shouldProbe) {
            session.lastBgLogProbeByItem.set(item.id, nowMs);
          }
          if (
            shouldProbe &&
            cmd &&
            resolveAntigravityTaskLogPath(
              this.#paths.runtimeDir,
              session.providerThread?.nativeThreadRef?.nativeId,
              cmd,
              new Set(session.backgroundTasks.map((t) => t.logPath).filter((p): p is string => Boolean(p))),
              { strictCommandMatch: true, allowDirFallback: false },
            )
          ) {
            const detached = detachedCommandOf(item);
            if (!session.midTurnBgCommands.has(detached.taskId)) {
              session.midTurnBgCommands.set(detached.taskId, detached);
              const { changed: bgChanged } = this.#syncBackgroundTasks(
                session,
                session.providerThread?.pendingBackgroundTasks as
                  | ReadonlyArray<Record<string, unknown>>
                  | undefined,
              );
              if (bgChanged) {
                this.#emitBackgroundTasks(session);
              }
            }
          }
        }
      }
      const bgLog = session.backgroundTaskLogByItem.get(item.id);
      if (bgLog && typeof item.output === "string" && item.output.length > 0 && item.status !== "running") {
        this.#writeBgLogSnapshot(bgLog, typeof item.input === "string" ? item.input : null, item.output);
      }
    }
    if (item.type === "compaction") {
      session.compaction ??= { usedTokens: session.lastTokenUsage?.usedTokens, reported: true };
      session.compaction.reported = true;
      if (item.status === "running" || item.status === "pending") {
        this.#setBgCompactionState(session, "preparing");
      } else if (item.status === "completed" || item.status === "failed") {
        this.#discardPreparedCompaction(session);
        if (item.status === "completed") {
          this.#onContextCompacted(session, typeof item.afterTokenCount === "number" || contextShrank(session));
        } else {
          this.#onCompactionFailed(session);
        }
        this.#setBgCompactionState(session, "idle");
      }
    }
    // A plan has a card of its own. The call that Claude makes for it is always refused, as the user decides on the plan.
    if (item.type === "proposed_plan" || (item.type === "dynamic_tool" && item.toolName === "ExitPlanMode")) return Effect.void;
    if (item.type === "file_change" && item.status === "completed") {
      const uiTurn = session.turnStarts.at(-1)?.uiTurn;
      if (uiTurn !== undefined) session.fileRollback.recordObservedFileChange(uiTurn, item);
    }
    const summary = normalizeToolSummary(item);
    if (!session.timelineSeqByItem.has(item.id)) {
      session.nextTimelineSeq += 1;
      session.timelineSeqByItem.set(item.id, session.nextTimelineSeq);
    }
    const seq = session.timelineSeqByItem.get(item.id);
    const isNew = !session.turnTools.has(item.id);
    const runs = item.type === "command_execution" && item.status === "running";
    session.turnTools.set(item.id, runs ? item : null);
    if (isNew) {
      for (const oldest of session.turnTools.keys()) {
        if (session.turnTools.size <= MAX_TURN_ITEMS) break;
        session.turnTools.delete(oldest);
        const oldBucket = session.toolBucketByItem.get(oldest);
        if (oldBucket === undefined) continue;
        session.toolBucketByItem.delete(oldest);
        const prevCount = session.toolBucketCounts.get(oldBucket) ?? 0;
        if (prevCount <= 1) session.toolBucketCounts.delete(oldBucket);
        else session.toolBucketCounts.set(oldBucket, prevCount - 1);
      }
      session.turnFoldEntries.push(toTurnFoldEntry(item));
      if (session.turnFoldEntries.length > MAX_TURN_ITEMS) {
        session.turnFoldEntries.splice(0, session.turnFoldEntries.length - MAX_TURN_ITEMS);
      }
    }
    const bucket = actionKindToGroupBucket(summary.actionKind);
    const prevBucket = session.toolBucketByItem.get(item.id);
    if (prevBucket !== bucket) {
      if (prevBucket !== undefined) {
        const prevCount = session.toolBucketCounts.get(prevBucket) ?? 0;
        if (prevCount <= 1) session.toolBucketCounts.delete(prevBucket);
        else session.toolBucketCounts.set(prevBucket, prevCount - 1);
      }
      session.toolBucketByItem.set(item.id, bucket);
      session.toolBucketCounts.set(bucket, (session.toolBucketCounts.get(bucket) ?? 0) + 1);
    }
    const groupSummary = formatToolBucketCounts(session.toolBucketCounts);
    this.#push("tool.updated", session.sessionId, {
      summary,
      groupSummary,
      ...(seq !== undefined ? { seq } : {}),
    });
    if (this.#promoteDetachedTurnCommands(session, item.id, false)) {
      this.#emitBackgroundTasks(session);
    }
    if (summary.viewedImagePath) {
      const imgPath = summary.viewedImagePath;
      void this.#runtime
        .runPromise(readViewedImageSize(imgPath, session.cwd).pipe(Effect.orElseSucceed(() => null)))
        .then((size) => {
          if (size) {
            this.#push("media.sizes", session.sessionId, {
              itemId: item.id,
              mediaSizes: { [imgPath]: size },
            });
          }
        });
    }
    return Effect.void;
  }

  /** The provider reports its turn: learn its id for interrupts, and its token usage. */
  #onProviderTurn(
    session: TuiSession,
    event: Extract<ProviderAdapter.ProviderAdapterEvent, { readonly type: "provider_turn.updated" }>,
  ): Effect.Effect<void> {
    const pt = event.providerTurn;
    if (pt.status !== "pending" && pt.status !== "running") {
      this.#cancelRequestsOfTurn(session, pt.id, pt.status, event.retainedRuntimeRequestIds);
    }
    if (event.threadId && event.threadId !== session.threadId) {
      return Effect.void;
    }
    const isRootThread = !session.providerThread || pt.providerThreadId === session.providerThread.id;
    if (!isRootThread) {
      return Effect.void;
    }
    const existingIdx = session.providerTurns.findIndex((t) => t.id === pt.id);
    if (existingIdx >= 0) {
      session.providerTurns[existingIdx] = pt;
    } else {
      session.providerTurns.push(pt);
    }
    if (
      pt.status === "pending" ||
      pt.status === "running" ||
      (session.activeTurnId !== null && session.activeProviderTurnId === null)
    ) {
      session.activeProviderTurnId = pt.id;
      if (session.pendingInterrupt && session.activeRuntime && session.providerThread) {
        session.pendingInterrupt = false;
        void this.#stopProviderTurn(session, session.activeRuntime, session.providerThread, pt.id);
      }
    }
    const turnUsage =
      "turnTokenUsage" in pt && pt.turnTokenUsage && typeof pt.turnTokenUsage === "object"
        ? (pt.turnTokenUsage as {
            readonly inputTokens?: number;
            readonly cachedInputTokens?: number;
            readonly outputTokens?: number;
            readonly reasoningOutputTokens?: number;
          })
        : null;
    if (pt.tokenUsage || turnUsage) {
      const base = pt.tokenUsage;
      const merged: TokenUsageInput = {
        ...(base ?? {}),
        usedTokens: base?.usedTokens ?? session.lastTokenUsage?.usedTokens ?? turnUsage?.inputTokens ?? 0,
        ...(turnUsage?.inputTokens !== undefined ? { inputTokens: turnUsage.inputTokens } : {}),
        ...(turnUsage?.cachedInputTokens !== undefined ? { cachedInputTokens: turnUsage.cachedInputTokens } : {}),
        ...(turnUsage?.outputTokens !== undefined ? { outputTokens: turnUsage.outputTokens } : {}),
        ...(turnUsage?.reasoningOutputTokens !== undefined
          ? { reasoningOutputTokens: turnUsage.reasoningOutputTokens }
          : {}),
      };
      if (!base && !session.lastTokenUsage && session.compactFloor === "measure") {
        // Nobody knows the size since the compaction; only count what the turn used.
        session.turnLastTokenUsage = normalizeTokenUsage(merged)?.next ?? null;
      } else {
        this.#applyTokenUsage(session, merged, { forceEmit: true });
      }
      void this.#readHarnessCompactPoint(session);
      if (this.#shouldPrepareCompaction(session)) {
        void this.#prepareBackgroundCompaction(session);
      }
    }
    return Effect.void;
  }

  /** A turn ended: report it, then decide what runs next (continuation, compaction, retry). */
  #onTurnTerminal(
    session: TuiSession,
    event: Extract<ProviderAdapter.ProviderAdapterEvent, { readonly type: "turn.terminal" }>,
    coalescer: ProviderTextDeltaCoalescer,
  ): Effect.Effect<void> {
    this.#cancelRequestsOfTurn(session, event.providerTurnId, event.status, event.retainedRuntimeRequestIds);
    if (session.providerThread && event.providerThreadId !== session.providerThread.id) {
      return Effect.void;
    }
    const wasAutoCompact = session.autoCompacting;
    if (session.activeTurnId === null && !wasAutoCompact) {
      return Effect.void;
    }
    if (session.silentTurnId !== null && session.silentTurnId === session.activeTurnId && event.status === "interrupted") {
      // Nobody interrupted anything: it was over.
      event = { ...event, status: "completed" };
    }
    session.silentTurnId = null;
    const lastFoldEntry = session.turnFoldEntries.at(-1);
    const lastStreamedAssistant =
      lastFoldEntry === undefined && session.lastAssistantTextByItem.size > 0
        ? Array.from(session.lastAssistantTextByItem.values()).at(-1)
        : undefined;
    const lastAssistantText =
      lastFoldEntry?.kind === "assistant"
        ? lastFoldEntry.text
        : lastStreamedAssistant;
    const agyNetworkBannerFailure: TurnFailureInfo | null =
      !wasAutoCompact &&
      event.status === "completed" &&
      session.driverKind === "antigravity" &&
      typeof lastAssistantText === "string" &&
      isAntigravityNetworkIssueBanner(lastAssistantText)
        ? {
            class: "transport_error",
            message: "There was a network issue connecting to Antigravity. Retry this turn.",
            code: "NETWORK_ERROR",
            retryable: true,
          }
        : null;
    const effectiveStatus = agyNetworkBannerFailure ? "failed" : event.status;
    const effectiveFailure: TurnFailureInfo | null =
      agyNetworkBannerFailure ??
      (effectiveStatus === "failed"
        ? ((event.failure as TurnFailureInfo | null | undefined) ?? null)
        : null);
    session.harnessState = effectiveStatus === "failed" ? "error" : "warm";
    session.lastActivityMs = Date.now();
    const retainedAssistantIds = computeRetainedAssistantIds(session.turnFoldEntries);
    // Codex says so by nothing else: what still runs when the turn is over goes on in the background.
    if (effectiveStatus === "completed" && this.#promoteDetachedTurnCommands(session, null, true)) {
      this.#emitBackgroundTasks(session);
    }
    this.#clearTurnState(session);
    return coalescer
      .flushTurn(`assistant:${session.sessionId}`)
      .pipe(
        Effect.andThen(coalescer.flushTurn(`reasoning:${session.sessionId}`)),
        Effect.andThen(
          Effect.sync(() => {
            this.#clearTurnTimeline(session);
            this.#accumulateTurnUsage(session);
            const compacting = session.pendingPromptText.startsWith("/compact");
            if (compacting) this.#onCompactionTurnEnd(session, effectiveStatus, event.providerTurnId);
            session.compaction = null;
            if (compacting) {
              // The next turn grows from what the compaction left.
            } else if (session.lastTokenUsage) {
              const curUsed = session.lastTokenUsage.usedTokens;
              session.lastTurnGrowth =
                session.prevRunUsedTokens !== null
                  ? Math.max(0, curUsed - session.prevRunUsedTokens)
                  : 0;
              session.prevRunUsedTokens = curUsed;
            }
            if (!wasAutoCompact) {
              const cutOff = effectiveStatus === "failed" || effectiveStatus === "interrupted";
              for (const [tid, detached] of session.midTurnBgCommands) {
                const cached = session.itemDetailCache.get(detached.itemId);
                const goesOn = cutOff
                  ? this.#findAgyProcess(session, detached) !== null
                  : !cached || cached.status === "running" || this.#goesOnInBackground(session, cached);
                if (!goesOn) session.midTurnBgCommands.delete(tid);
              }
              const { changed: bgChanged } = this.#syncBackgroundTasks(
                session,
                session.providerThread?.pendingBackgroundTasks as
                  | ReadonlyArray<Record<string, unknown>>
                  | undefined,
              );
              if (bgChanged) {
                this.#emitBackgroundTasks(session);
              }
              session.latestTodos = pauseActiveTodoSteps(session.latestTodos);
              if (hasUnfinishedTodoSteps(session.latestTodos)) {
                session.todosSyncHintReason =
                  effectiveStatus === "completed" ? "resume_incomplete" : "resume_after_interrupt";
              } else {
                session.todosSyncHintReason = null;
              }
            }
            if (!wasAutoCompact) {
              session.lastFailure = effectiveFailure;
              if (effectiveStatus === "completed") {
                session.autoResumeAttempt = 0;
                session.lastUsageLimitResetAt = null;
                this.#cancelPendingRecovery(session, "completed");
              } else if (effectiveStatus === "interrupted") {
                session.autoResumeAttempt = 0;
                this.#cancelPendingRecovery(session, "interrupted");
              }
            }
            this.#push("turn.completed", session.sessionId, {
              status: effectiveStatus,
              failure: effectiveFailure,
              nativeThreadId: session.providerThread?.nativeThreadRef?.nativeId ?? null,
              retainedAssistantIds,
              pendingBackgroundTasks: session.pendingBackgroundTaskCount,
              backgroundTasks: session.backgroundTasks,
              canResume:
                !wasAutoCompact &&
                (effectiveStatus === "failed" || effectiveStatus === "interrupted"),
              supportsNativeResume: Boolean(session.activeRuntime?.runtime.resumeTurn),
              ...(wasAutoCompact ? { isBackgroundCompaction: true } : {}),
            });
            this.#emitSessionStatus(session);
            this.#scheduleIdleReap(session);
            if (!wasAutoCompact && effectiveStatus === "failed" && !this.#disposed) {
              this.#maybeScheduleAutoRecovery(session, effectiveFailure);
            }
            if (wasAutoCompact) this.#finishAutoCompaction(session);
            else if (effectiveStatus !== "completed") this.#clearPendingContinuations(session);
            // A waiting continuation goes first; its own end triggers compaction again.
            const continuing = session.pendingContinuations.length > 0;
            if (continuing) queueMicrotask(() => this.#dispatchNextContinuation(session));
            this.#refreshSessionUsageBackground(session);
            if (
              session.cachedModels.length === 0 ||
              session.driverKind === "antigravity" ||
              session.driverKind === "acpRegistry"
            ) {
              void this.#refreshLiveModels(session);
            }
            if (
              !wasAutoCompact &&
              effectiveStatus === "completed" &&
              !session.titleGenerated &&
              session.pendingPromptText &&
              !session.pendingPromptText.trim().startsWith("/compact")
            ) {
              void this.#maybeGenerateTitle(session);
            }
            if (
              !wasAutoCompact &&
              !continuing &&
              effectiveStatus === "completed" &&
              !session.pendingPromptText.trim().startsWith("/compact")
            ) {
              this.#maybeAutoCompact(session);
            }
            if (!this.#isBusy(session)) {
              if (session.codexCompactionDirty) {
                void this.#refreshCodexCompactionConfig(session);
              }
              if (session.claudeCompactionDirty) {
                void this.#recycleClaudeForCompactionReset(session);
              }
            }
          }),
        ),
      );
  }

  #appendCommandOutput(sessionId: string, itemId: string, chunk: string, replace: boolean): void {
    const screen = this.#commandOutput.append(sessionId, itemId, chunk, replace);
    const session = this.#sessions.get(sessionId);
    if (session) {
      const cached = session.itemDetailCache.get(itemId);
      if (cached && cached.type === "command_execution" && cached.status === "running") {
        const detected = detectBackgroundCommandTask(cached, terminalOutputResumeText(screen));
        if (detected && !session.midTurnBgCommands.has(detected.taskId)) {
          session.midTurnBgCommands.set(detected.taskId, detected);
          const { changed: bgChanged } = this.#syncBackgroundTasks(
            session,
            session.providerThread?.pendingBackgroundTasks as
              | ReadonlyArray<Record<string, unknown>>
              | undefined,
          );
          if (bgChanged) {
            this.#emitBackgroundTasks(session);
          }
        }
      }
    }
    const bgLog = session?.backgroundTaskLogByItem.get(itemId);
    if (bgLog) {
      if (replace) {
        const task = session?.backgroundTasks.find((t) => t.itemId === itemId);
        this.#writeBgLogSnapshot(bgLog, task?.command ?? null, terminalOutputResumeText(screen));
      } else if (chunk.length > 0) {
        try {
          NodeFS.appendFileSync(bgLog, chunk, { mode: 0o600 });
        } catch {}
      }
    }
  }

  subscribeCommand(clientId: string, sessionId: string, itemId: string): void {
    if (this.#commandOutput.subscribe(clientId, sessionId, itemId)) return;
    const session = this.#sessions.get(sessionId);
    if (!session) return;
    const item = session.itemDetailCache.get(itemId);
    const show = (text: string, truncated: boolean, running: boolean) =>
      this.#push("command_output.frame", sessionId, { itemId, kind: "replace", text, truncated, running }, clientId);
    if (item && item.type === "command_execution" && item.output) {
      show(item.output, false, item.status === "running");
      return;
    }
    const bgTask = session.backgroundTasks.find((t) => t.itemId === itemId || t.taskId === itemId);
    if (!bgTask?.logPath) return;
    try {
      const tail = readTailUtf8(bgTask.logPath, MAX_BG_LOG_TAIL_BYTES);
      if (tail.text.length > 0) show(tail.text, tail.truncated, true);
    } catch {}
  }

  unsubscribeCommand(clientId: string, sessionId: string, itemId: string): void {
    this.#commandOutput.unsubscribe(clientId, sessionId, itemId);
  }

  unsubscribeClient(clientId: string): void {
    this.#commandOutput.unsubscribeClient(clientId);
  }

  getItemDetail(sessionId: string, itemId: string) {
    const session = this.#sessions.get(sessionId);
    if (!session) throw new Error(`Unknown session: ${sessionId}`);
    // Older items are gone, and a handoff asks for hundreds of them: no error.
    return { item: session.itemDetailCache.get(itemId) ?? null };
  }

  workspaceFiles(cwd: string, query: string) {
    return { files: listWorkspaceFiles(cwd, query) };
  }

  #effectiveIdleTimeoutMs(session: TuiSession, nowMs = Date.now()): number {
    const rt = session.activeRuntime?.runtime as
      | { readonly idleTimeoutMs?: number | undefined; readonly canResumeAfterRestart?: boolean | undefined }
      | undefined;
    const runtimeTimeout = rt?.idleTimeoutMs;
    const canResume = rt?.canResumeAfterRestart ?? session.canResumeRuntime;
    return computeHarnessIdleTimeoutMs({
      driverKind: session.driverKind,
      runtimeIdleTimeoutMs: runtimeTimeout,
      canResume,
      hasPreparedCompaction: session.preparedCompaction !== null || session.preparingCompaction,
      nowMs,
    });
  }

  #scheduleIdleReap(session: TuiSession): void {
    if (session.idleTimer) {
      clearTimeout(session.idleTimer);
      session.idleTimer = null;
    }
    const timeoutMs = this.#effectiveIdleTimeoutMs(session);
    if (timeoutMs <= 0) return;
    session.idleTimer = setTimeout(() => {
      session.idleTimer = null;
      void this.#reapIfIdle(session).catch((err) => console.error("[eixo daemon] idle reap failed:", err));
    }, timeoutMs);
    session.idleTimer.unref();
  }

  async #reapIfIdle(session: TuiSession): Promise<void> {
    if (!session.activeRuntime) return;
    if (
      this.#isBusy(session) ||
      session.preparingCompaction ||
      session.pendingRequests.size > 0 ||
      session.pendingContinuations.length > 0 ||
      session.pendingBackgroundTaskCount > 0 ||
      session.backgroundTasks.length > 0 ||
      (session.pendingRecovery !== null && session.pendingRecovery.kind !== "usage_limit")
    ) {
      this.#scheduleIdleReap(session);
      return;
    }
    const entry = session.activeRuntime;
    const hasPending = await this.#runtime
      .runPromise(
        (entry.runtime.hasPendingBackgroundWork ?? Effect.succeed(false)).pipe(
          Effect.orElseSucceed(() => false),
        ),
      )
      .catch(() => false);
    if (hasPending) {
      this.#scheduleIdleReap(session);
      return;
    }
    const nowMs = Date.now();
    const timeoutMs = this.#effectiveIdleTimeoutMs(session, nowMs);
    if (timeoutMs <= 0) return;
    const idleFor = nowMs - session.lastActivityMs;
    if (idleFor < timeoutMs - 50) {
      this.#scheduleIdleReap(session);
      return;
    }
    await this.#releaseSessionRuntime(session, "reaped");
  }

  #clearBackgroundWork(session: TuiSession, reason: "terminated" | "lost"): void {
    this.#clearDetachedWatch(session);
    session.midTurnBgCommands.clear();
    if (session.providerThread && "pendingBackgroundTasks" in session.providerThread) {
      session.providerThread = {
        ...session.providerThread,
        pendingBackgroundTasks: [],
      } as OrchestrationV2ProviderThread;
    }
    const { changed } = this.#syncBackgroundTasks(session, [], reason);
    if (changed && this.#sessions.get(session.sessionId) === session) {
      this.#emitBackgroundTasks(session);
    }
  }

  #releaseSessionRuntime(session: TuiSession, nextState: "reaped" | "cold"): Promise<void> {
    const entry = session.activeRuntime;
    session.opening = null;
    session.openAttempt += 1;
    this.#discardPreparedCompaction(session);
    this.#clearPendingContinuations(session);
    this.#clearBackgroundWork(session, "lost");
    this.#cancelRequests(session);
    session.activeRuntime = null;
    session.stopping = null;
    session.claudeCustomCompactWindowApplied = false;
    session.claudeCompactionDirty = false;
    if (entry) session.harnessState = nextState;
    const runningTurnId = session.activeProviderTurnId;
    // Without a harness it may still be a compaction that waits for one, and a prompt that waits for that.
    if (session.activeTurnId !== null) this.#settleActiveTurn(session, "interrupted");
    if (!entry) return session.closing ?? Promise.resolve();
    this.#subagents.cancelNative(session);
    const closing = this.#detachRuntime(session, entry, runningTurnId).finally(() => {
      if (session.closing === closing) session.closing = null;
      if (this.#sessions.get(session.sessionId) === session) {
        this.#emitSessionStatus(session);
      }
    });
    session.closing = closing;
    return closing;
  }

  /** Lets go of a runtime, closing it unless other sessions still share it. */
  async #detachRuntime(session: TuiSession, entry: ActiveRuntimeEntry, runningTurnId: ProviderTurnId | null): Promise<void> {
    entry.attachedSessions.delete(session.sessionId);
    entry.pruneEmittedText?.(session.sessionId);
    if (entry.shared) {
      const { providerThread } = session;
      if (providerThread && entry.runtime.unloadThread) {
        entry.unloading += 1;
        // The process lives on for the others, and with it a turn that nobody stops.
        const stop =
          runningTurnId === null
            ? Effect.void
            : entry.runtime.interruptTurn({ providerThread, providerTurnId: runningTurnId }).pipe(Effect.ignore);
        await this.#runtime
          .runPromise(
            stop.pipe(
              Effect.andThen(entry.runtime.unloadThread({ providerThread, awaitClosed: true })),
              Effect.timeout(UNLOAD_THREAD_TIMEOUT_MS),
              Effect.ignore,
            ),
          )
          .catch(() => {});
        entry.unloading -= 1;
      }
      // Whoever is still leaving would wait forever for an answer of a process that is gone.
      if (entry.attachedSessions.size > 0 || entry.unloading > 0 || entry.releasing) return;
      this.#sharedRuntimes.delete(entry.driverKind);
    }
    entry.releasing = true;
    if (entry.eventFiber) {
      await this.#runtime.runPromise(Fiber.interrupt(entry.eventFiber)).catch(() => {});
      entry.eventFiber = null;
    }
    await this.#runtime.runPromise(Scope.close(entry.scope, Exit.void)).catch(() => {});
  }

  /** The harness process went away by itself: fail what was running and let the next turn reopen it. */
  #handleRuntimeLost(entry: ActiveRuntimeEntry, cause: unknown): void {
    if (entry.releasing) return;
    entry.releasing = true;
    if (entry.shared) this.#sharedRuntimes.delete(entry.driverKind);
    const closed = this.#runtime.runPromise(Scope.close(entry.scope, Exit.void)).catch(() => {});
    const message = cause instanceof Error ? cause.message : String(cause);
    for (const sid of entry.attachedSessions) {
      const session = this.#sessions.get(sid);
      if (!session || session.activeRuntime !== entry) continue;
      const wasRunning = session.activeTurnId !== null;
      const wasAutoCompact = session.autoCompacting;
      session.activeRuntime = null;
      session.opening = null;
      session.harnessState = "error";
      const closing = closed.finally(() => {
        if (session.closing === closing) session.closing = null;
      });
      session.closing = closing;
      this.#discardPreparedCompaction(session);
      this.#clearPendingContinuations(session);
      this.#clearBackgroundWork(session, "lost");
      this.#subagents.cancelNative(session);
      const failure: TurnFailureInfo = { class: "transport_error", message, code: null, retryable: true };
      this.#cancelRequests(session);
      if (wasRunning) {
        this.#settleActiveTurn(session, "failed", failure);
      } else {
        this.#push("session.error", sid, { message });
        this.#emitSessionStatus(session);
      }
      if (wasRunning && !wasAutoCompact) this.#maybeScheduleAutoRecovery(session, failure);
    }
  }

  /**
   * Single admission check for turn starts, resumes, continuations, compactions and rewinds.
   * When `allowWaitingForBackgroundCompaction` is true, a prompt or resume may wait for an
   * in-flight background compaction (`autoCompacting`), while still refusing concurrent turns,
   * turn starts, and rewinds.
   */
  #busyReason(
    session: TuiSession,
    opts?: { readonly allowWaitingForBackgroundCompaction?: boolean },
  ): "rewinding" | "turn_running" | null {
    if (session.rewinding) return "rewinding";
    if (session.startingTurn) return "turn_running";
    if (session.activeTurnId !== null) {
      if (opts?.allowWaitingForBackgroundCompaction && session.autoCompacting) {
        return null;
      }
      return "turn_running";
    }
    return null;
  }

  #isBusy(session: TuiSession): boolean {
    return this.#busyReason(session) !== null;
  }

  #clearIdleTimers(session: TuiSession): void {
    if (session.idleTimer) clearTimeout(session.idleTimer);
    session.idleTimer = null;
  }

  #clearDetachedWatch(session: TuiSession): void {
    if (session.detachedWatch) clearTimeout(session.detachedWatch);
    session.detachedWatch = null;
  }

  /** Forgets the running turn and everything collected for it. */
  #clearTurnState(session: TuiSession): void {
    session.activeTurnId = null;
    session.activeProviderTurnId = null;
    session.pendingInterrupt = false;
    session.turnFoldEntries = [];
    session.turnTools.clear();
    session.toolBucketByItem.clear();
    session.toolBucketCounts.clear();
    session.lastBgLogProbeByItem.clear();
    session.completedAssistantIds.clear();
  }

  #clearTurnTimeline(session: TuiSession): void {
    session.timelineSeqByItem.clear();
    session.nextTimelineSeq = 0;
    session.turnStepPhase = 0;
    session.commandStepPhaseByItem.clear();
    session.lastAssistantTextByItem.clear();
    session.lastReasoningTextByItem.clear();
  }

  /** Unblocks a prompt that was waiting for background compaction to end. */
  #finishAutoCompaction(session: TuiSession): void {
    session.autoCompacting = false;
    session.autoCompactDone?.resolve();
    session.autoCompactDone = null;
    this.#setBgCompactionState(session, "idle");
  }

  /**
   * Ends whatever is running without hearing from the provider (force stop, crash, sign-out) and
   * tells the TUI. A start that is still in flight sees the new epoch and gives up quietly.
   */
  #settleActiveTurn(session: TuiSession, status: "interrupted" | "failed", failure: TurnFailureInfo | null = null): void {
    const onlyCompacting = session.autoCompacting && !session.startingTurn;
    session.startEpoch += 1;
    session.startingTurn = false;
    this.#clearTurnState(session);
    this.#clearTurnTimeline(session);
    session.activeRuntime?.pruneEmittedText?.(session.sessionId);
    this.#forgetAllRequests(session);
    if (session.autoCompacting) this.#finishAutoCompaction(session);
    session.latestTodos = pauseActiveTodoSteps(session.latestTodos);
    if (hasUnfinishedTodoSteps(session.latestTodos)) {
      session.todosSyncHintReason = "resume_after_interrupt";
    }
    session.lastFailure = failure;
    this.#push("turn.completed", session.sessionId, {
      status,
      failure,
      nativeThreadId: session.providerThread?.nativeThreadRef?.nativeId ?? null,
      retainedAssistantIds: [],
      canResume: !onlyCompacting,
      supportsNativeResume: Boolean(session.activeRuntime?.runtime.resumeTurn),
      ...(onlyCompacting ? { isBackgroundCompaction: true } : {}),
    });
    this.#emitSessionStatus(session);
    if (!this.#isBusy(session)) {
      if (session.codexCompactionDirty) {
        void this.#refreshCodexCompactionConfig(session);
      }
      if (session.claudeCompactionDirty) {
        void this.#recycleClaudeForCompactionReset(session);
      }
    }
  }

  /** Drops a start the provider has not seen yet; the turn costs nothing and leaves no trace. */
  #abortStart(session: TuiSession): void {
    session.startEpoch += 1;
    session.startingTurn = false;
    if (session.activeTurnId !== null && !session.autoCompacting) {
      this.#clearTurnState(session);
      session.harnessState = session.activeRuntime ? "warm" : "reaped";
    }
    this.#push("turn.completed", session.sessionId, {
      status: "interrupted",
      failure: null,
      abortedBeforeStart: true,
      nativeThreadId: session.providerThread?.nativeThreadRef?.nativeId ?? null,
      retainedAssistantIds: [],
      canResume: session.hadPriorTurns,
    });
    this.#emitSessionStatus(session);
    this.#scheduleIdleReap(session);
  }

  /**
   * Runs one turn start. `assertCurrent` throws once the start was stopped, closed or replaced, so
   * call it after every await; whoever stopped it has already told the TUI, and `aborted` is returned.
   */
  async #runTurnStart<T>(
    session: TuiSession,
    aborted: T,
    run: (assertCurrent: () => void, isCurrent: () => boolean) => Promise<T>,
  ): Promise<T> {
    // A prompt or resume may wait for background compaction, but never for another turn or a rewind.
    const busy = this.#busyReason(session, { allowWaitingForBackgroundCompaction: true });
    if (busy === "rewinding") {
      throw new Error("A rewind is already in progress");
    }
    if (busy !== null) {
      throw new Error("A turn is already running");
    }
    session.startEpoch += 1;
    const epoch = session.startEpoch;
    const isCurrent = () => session.startEpoch === epoch && this.#sessions.get(session.sessionId) === session;
    session.startingTurn = true;
    // The prompt may wait for a compaction that was asked to stop.
    if (!session.autoCompacting) session.pendingInterrupt = false;
    session.lastActivityMs = Date.now();
    this.#clearIdleTimers(session);
    try {
      await session.autoCompactDone?.promise;
      if (session.stopping) await Promise.race([session.stopping, sleep(STOP_SETTLE_MS, undefined, { ref: false })]);
      if (!isCurrent()) return aborted;
      return await run(() => {
        if (!isCurrent()) throw new Error("This turn start was stopped.");
      }, isCurrent);
    } catch (err) {
      if (!isCurrent()) return aborted;
      this.#clearTurnState(session);
      session.harnessState = "error";
      this.#emitSessionStatus(session);
      throw err;
    } finally {
      if (session.startEpoch === epoch) session.startingTurn = false;
      if (this.#sessions.get(session.sessionId) === session && !this.#isBusy(session)) {
        this.#scheduleIdleReap(session);
        this.#dispatchNextContinuation(session);
      }
    }
  }

  /** Marks a turn as running and returns the part of the adapter input every kind of turn shares. */
  #beginTurn(session: TuiSession, providerThread: OrchestrationV2ProviderThread) {
    const nativeThreadHasTurns = hasSpoken(session);
    session.nextRunExecutionSeq += 1;
    session.activeRunOrdinal += 1;
    session.activeProviderTurnOrdinal += 1;
    session.hadPriorTurns = true;
    const suffix = `${session.sessionId}:${session.runNonce}:${session.nextRunExecutionSeq}`;
    const runId = RunId.make(`run:${suffix}`);
    session.activeTurnId = runId;
    session.activeProviderTurnId = null;
    session.turnLastTokenUsage = null;
    session.harnessState = "running";
    session.completedAssistantIds.clear();
    session.turnMode = this.#modeOf(session);
    const runtimePolicy = this.#policyFor(session);
    return {
      appThread: {
        ...session.appThread,
        runtimeMode: runtimePolicy.runtimeMode,
        interactionMode: runtimePolicy.interactionMode,
      } as OrchestrationV2AppThread,
      threadId: session.threadId,
      runId,
      runOrdinal: session.activeRunOrdinal,
      providerTurnOrdinal: session.activeProviderTurnOrdinal,
      nativeThreadHasTurns,
      attemptId: RunAttemptId.make(`attempt:${suffix}`),
      rootNodeId: NodeId.make(`node:${suffix}`),
      providerThread,
      modelSelection: session.modelSelection,
      runtimePolicy,
    };
  }

  async #checkNetworkChange(): Promise<void> {
    if (this.#sessions.size === 0) return;
    const next = networkFingerprint();
    if (next === this.#lastNetFingerprint) return;
    this.#lastNetFingerprint = next;
    for (const session of this.#sessions.values()) {
      const pendingRec = session.pendingRecovery;
      if (
        pendingRec &&
        pendingRec.kind === "transient_network" &&
        !this.#isBusy(session) &&
        session.pendingRequests.size === 0 &&
        pendingRec.retryAtMs > Date.now() + 1_000
      ) {
        this.#rescheduleRecoverySoon(session, 750);
      }
      const entry = session.activeRuntime;
      if (!entry || this.#isBusy(session) || session.pendingRequests.size > 0) continue;
      const shouldRelease = await this.#runtime
        .runPromise(
          (entry.runtime.releaseOnNetworkChange ?? Effect.succeed(false)).pipe(
            Effect.orElseSucceed(() => false),
          ),
        )
        .catch(() => false);
      if (
        shouldRelease &&
        session.activeRuntime === entry &&
        !this.#isBusy(session) &&
        session.pendingRequests.size === 0
      ) {
        await this.#releaseSessionRuntime(session, "reaped");
      }
    }
  }

  #cancelPendingRecovery(session: TuiSession, reason: string, emit = true): boolean {
    if (session.recoveryTimer) {
      clearTimeout(session.recoveryTimer);
      session.recoveryTimer = null;
    }
    const hadPending = session.pendingRecovery !== null;
    session.pendingRecovery = null;
    if (hadPending && emit) {
      this.#push("turn.recovery_cleared", session.sessionId, { reason });
    }
    return hadPending;
  }

  #armRecoveryTimer(session: TuiSession, delayMs: number): void {
    if (session.recoveryTimer) {
      clearTimeout(session.recoveryTimer);
      session.recoveryTimer = null;
    }
    session.recoveryTimer = setTimeout(() => {
      session.recoveryTimer = null;
      const rec = session.pendingRecovery;
      if (!rec || this.#disposed || this.#sessions.get(session.sessionId) !== session) return;
      if (this.#isBusy(session) || session.pendingRequests.size > 0) {
        session.pendingRecovery = null;
        this.#push("turn.recovery_cleared", session.sessionId, { reason: "superseded" });
        return;
      }
      const effective = resolveTurnRecoveryConfig(this.#paths.configDir, session.recoveryOverrides);
      const cancelReason = pendingRecoveryCancellationReason(rec, effective);
      if (cancelReason) {
        session.pendingRecovery = null;
        this.#push("turn.recovery_cleared", session.sessionId, { reason: cancelReason });
        return;
      }
      const effectiveMaxAttempts =
        rec.kind === "usage_limit" && rec.resetAt !== null
          ? rec.maxAttempts
          : effective.autoResumeMaxRetries;
      if (rec.kind === "usage_limit" && rec.resetAt) {
        session.lastUsageLimitResetAt = rec.resetAt;
      } else {
        session.autoResumeAttempt = rec.attempt;
      }
      session.pendingRecovery = null;
      this.#push("turn.recovery_cleared", session.sessionId, { reason: "executing" });
      const summary =
        rec.kind === "usage_limit"
          ? "Auto-resuming after quota reset..."
          : `Auto-retrying turn (${rec.attempt}/${effectiveMaxAttempts})...`;
      void this.#executeResumeTurn(session, {
        reason: rec.kind === "usage_limit" ? "auto_usage_limit" : "auto_network",
        reopenRuntime: rec.reopenRuntime,
        summary,
      }).catch((err) => {
        const failure: TurnFailureInfo = {
          class: rec.reopenRuntime ? "transport_error" : "provider_error",
          message: err instanceof Error ? err.message : String(err),
          code: null,
          retryable: true,
        };
        session.lastFailure = failure;
        this.#push("turn.completed", session.sessionId, {
          status: "failed",
          failure,
          nativeThreadId: session.providerThread?.nativeThreadRef?.nativeId ?? null,
          retainedAssistantIds: [],
          pendingBackgroundTasks: session.pendingBackgroundTaskCount,
          backgroundTasks: session.backgroundTasks,
          canResume: true,
          supportsNativeResume: Boolean(session.activeRuntime?.runtime.resumeTurn),
        });
        this.#emitSessionStatus(session);
        this.#scheduleIdleReap(session);
        if (!this.#disposed) {
          this.#maybeScheduleAutoRecovery(session, failure);
        }
      });
    }, Math.max(0, delayMs));
    session.recoveryTimer.unref();
  }

  #rescheduleRecoverySoon(session: TuiSession, delayMs: number): void {
    const rec = session.pendingRecovery;
    if (!rec) return;
    const retryAtMs = Date.now() + Math.max(0, delayMs);
    session.pendingRecovery = { ...rec, retryAtMs };
    this.#armRecoveryTimer(session, delayMs);
    this.#push("turn.recovery_scheduled", session.sessionId, {
      kind: rec.kind,
      reason: rec.reason,
      attempt: rec.attempt,
      maxAttempts: rec.maxAttempts,
      retryAtMs,
      delayMs: Math.max(0, delayMs),
      resetAt: rec.resetAt,
      message: rec.message,
    });
  }

  #maybeScheduleAutoRecovery(
    session: TuiSession,
    failure: TurnFailureInfo | null | undefined,
  ): boolean {
    if (this.#disposed || !this.#sessions.has(session.sessionId)) return false;
    if (this.#isBusy(session) || session.pendingRequests.size > 0) {
      return false;
    }
    const config = resolveTurnRecoveryConfig(this.#paths.configDir, session.recoveryOverrides);
    const decision = decideAutoRecovery({
      failure,
      nowMs: Date.now(),
      attempt: session.autoResumeAttempt,
      lastUsageLimitResetAt: session.lastUsageLimitResetAt,
      config,
    });
    if (decision.action !== "retry") {
      return false;
    }
    this.#cancelPendingRecovery(session, "rescheduled", false);
    session.pendingRecovery = {
      kind: decision.kind,
      reason: decision.reason,
      attempt: decision.attempt,
      maxAttempts: decision.maxAttempts,
      retryAtMs: decision.retryAtMs,
      resetAt: decision.resetAt,
      reopenRuntime: decision.reopenRuntime,
      message: decision.message,
    };
    this.#armRecoveryTimer(session, decision.delayMs);
    this.#push("turn.recovery_scheduled", session.sessionId, {
      kind: decision.kind,
      reason: decision.reason,
      attempt: decision.attempt,
      maxAttempts: decision.maxAttempts,
      retryAtMs: decision.retryAtMs,
      delayMs: decision.delayMs,
      resetAt: decision.resetAt,
      message: decision.message,
    });
    return true;
  }

  #emitTodosUpdate(
    session: TuiSession,
    planId: string | null,
    explanation: string | null,
    steps: ReadonlyArray<TodoStepSnapshot>,
  ): void {
    if (todosEqual(session.latestTodos, steps)) {
      return;
    }
    session.latestTodos = steps;
    session.todosSyncHintReason = null;
    this.#push("todos.updated", session.sessionId, {
      planId,
      explanation,
      steps,
    });
  }

  #clearContinuationRequest(request: ProviderContinuationRequests.ProviderContinuationRequest): void {
    const clearEff = request.clearIfCurrent?.() ?? request.dispatchIfCurrent?.(Effect.void);
    if (!clearEff) return;
    void this.#runtime.runPromise(clearEff.pipe(Effect.ignore)).catch(() => {});
  }

  #clearPendingContinuations(session: TuiSession): void {
    for (const [timer, sid] of this.#continuationDelayTimers.entries()) {
      if (sid === session.sessionId) {
        clearTimeout(timer);
        this.#continuationDelayTimers.delete(timer);
      }
    }
    if (session.pendingContinuations.length === 0) return;
    const queued = session.pendingContinuations.splice(0, session.pendingContinuations.length);
    for (const req of queued) {
      this.#clearContinuationRequest(req);
    }
  }

  #startContinuationConsumer(): void {
    const self = this;
    const loop = Effect.gen(function* () {
      const requests = yield* ProviderContinuationRequests.ProviderContinuationRequests;
      while (!self.#disposed) {
        const tracked = yield* requests.take;
        yield* Effect.promise(async () => {
          try {
            await self.#handleContinuationRequest(tracked.request);
          } catch {
            self.#clearContinuationRequest(tracked.request);
          } finally {
            tracked.release();
          }
        });
      }
    }).pipe(Effect.catchCause(() => Effect.void));
    this.#continuationFiber = this.#runtime.runFork(loop);
  }

  #findSessionForContinuation(
    request: ProviderContinuationRequests.ProviderContinuationRequest,
  ): TuiSession | undefined {
    for (const session of this.#sessions.values()) {
      if (
        session.threadId === request.threadId ||
        (session.providerThread && session.providerThread.id === request.providerThreadId)
      ) {
        return session;
      }
    }
    return undefined;
  }

  async #handleContinuationRequest(
    request: ProviderContinuationRequests.ProviderContinuationRequest,
  ): Promise<void> {
    if (this.#disposed) {
      this.#clearContinuationRequest(request);
      return;
    }
    const session = this.#findSessionForContinuation(request);
    if (!session) {
      this.#clearContinuationRequest(request);
      return;
    }
    if (request.delayMs !== undefined && request.delayMs > 0) {
      const { delayMs, ...ready } = request;
      const timer = setTimeout(() => {
        this.#continuationDelayTimers.delete(timer);
        void this.#handleContinuationRequest(ready).catch(() => this.#clearContinuationRequest(ready));
      }, delayMs);
      timer.unref();
      this.#continuationDelayTimers.set(timer, session.sessionId);
      return;
    }
    if (this.#isBusy(session)) {
      if (session.pendingContinuations.length >= 16) {
        const dropped = session.pendingContinuations.shift();
        if (dropped) this.#clearContinuationRequest(dropped);
      }
      session.pendingContinuations.push(request);
      return;
    }
    await this.#dispatchContinuationTurn(session, request);
  }

  #dispatchNextContinuation(session: TuiSession): void {
    if (this.#disposed || this.#isBusy(session)) return;
    const next = session.pendingContinuations.shift();
    if (next) void this.#dispatchContinuationTurn(session, next).catch(() => this.#clearContinuationRequest(next));
  }

  async #dispatchContinuationTurn(
    session: TuiSession,
    request: ProviderContinuationRequests.ProviderContinuationRequest,
  ): Promise<void> {
    if (this.#disposed || this.#sessions.get(session.sessionId) !== session) {
      this.#clearContinuationRequest(request);
      return;
    }
    if (this.#isBusy(session)) {
      session.pendingContinuations.unshift(request);
      return;
    }
    if (!session.activeRuntime || !session.providerThread) {
      this.#clearContinuationRequest(request);
      return;
    }
    // Atomically validate the adapter's wake latch BEFORE invoking startTurn so we never
    // hold the adapter's continuationPermit across startTurn (which re-acquires it).
    if (request.dispatchIfCurrent) {
      const claimed = await this.#runtime
        .runPromise(request.dispatchIfCurrent(Effect.sync(() => true)))
        .catch(() => Option.none<boolean>());
      if (Option.isNone(claimed)) return;
      // The latch is ours now and cannot be claimed twice, so go round again without it.
      const { dispatchIfCurrent: _claimed, ...ready } = request;
      return this.#dispatchContinuationTurn(session, ready);
    }

    const entry = session.activeRuntime;
    const providerThread = session.providerThread;
    try {
      await this.#runTurnStart(session, undefined, async () => {
        const turn = this.#beginTurn(session, providerThread);
        const messageId =
          request.messageId ?? MessageId.make(`cont:${session.sessionId}:${NodeCrypto.randomUUID().slice(0, 8)}`);
        this.#push("turn.started", session.sessionId, {
          runId: turn.runId,
          messageId,
          text: "",
          isContinuation: true,
          summary: request.notification?.summary ?? request.detail ?? null,
        });
        this.#emitSessionStatus(session);
        await this.#runtime.runPromise(
          entry.runtime.startTurn({
            ...turn,
            message: {
              messageId,
              text: request.detail ?? "Background task completed.",
              attachments: [],
              createdBy: "agent",
              creationSource: request.delivery === "message_text" ? "server" : "provider",
            },
          }),
        );
        this.#endSilentWake(session);
      });
    } catch (err) {
      this.#clearContinuationRequest(request);
      this.#push("turn.completed", session.sessionId, {
        status: "failed",
        failure: { message: String(err) },
        nativeThreadId: session.providerThread?.nativeThreadRef?.nativeId ?? null,
        retainedAssistantIds: [],
        pendingBackgroundTasks: session.pendingBackgroundTaskCount,
      });
    }
  }

  #bgLogsDir(): string {
    const dir = NodePath.join(this.#paths.dataDir, "bg-logs");
    try {
      NodeFS.mkdirSync(dir, { recursive: true, mode: 0o700 });
    } catch {}
    return dir;
  }

  #ensureBgLogFile(
    session: TuiSession,
    taskId: string,
    itemId: string | null,
    command: string | null,
    providerLogPath: string | null,
    claimedLogs: Set<string>,
  ): string | null {
    if (providerLogPath && NodeFS.existsSync(providerLogPath)) {
      claimedLogs.add(providerLogPath);
      return providerLogPath;
    }
    if (session.driverKind === "antigravity") {
      // Once found it stays: later, the start of the task may be too far back in agy's notes.
      const detached = session.midTurnBgCommands.get(taskId);
      const exact = detached?.agyLog ?? this.#findAgyLog(session, command, claimedLogs);
      if (exact && detached) session.midTurnBgCommands.set(taskId, { ...detached, agyLog: exact });
      const agyLog =
        exact ??
        resolveAntigravityTaskLogPath(
          this.#paths.runtimeDir,
          session.providerThread?.nativeThreadRef?.nativeId,
          command,
          claimedLogs,
        );
      if (agyLog) {
        claimedLogs.add(agyLog);
        return agyLog;
      }
    }
    const existing = session.backgroundTaskLogs.get(taskId);
    if (existing) {
      if (itemId) session.backgroundTaskLogByItem.set(itemId, existing);
      claimedLogs.add(existing);
      return existing;
    }
    try {
      const dir = this.#bgLogsDir();
      const file = NodePath.join(
        dir,
        `${sanitizeBgLogToken(session.sessionId)}-${sanitizeBgLogToken(taskId)}.log`,
      );
      let initial = "";
      if (command) {
        initial += `$ ${command}\n`;
      }
      if (itemId) {
        const text = this.#commandOutput.textOf(session.sessionId, itemId);
        if (text !== null) {
          initial += text;
        } else {
          const item = session.itemDetailCache.get(itemId);
          if (item && item.type === "command_execution" && typeof item.output === "string" && item.output) {
            initial += item.output;
          }
        }
      }
      NodeFS.writeFileSync(file, initial, { mode: 0o600 });
      session.backgroundTaskLogs.set(taskId, file);
      if (itemId) session.backgroundTaskLogByItem.set(itemId, file);
      return file;
    } catch {
      return null;
    }
  }

  #writeBgLogSnapshot(logPath: string, command: string | null, text: string): void {
    try {
      const header = command ? `$ ${command}\n` : "";
      NodeFS.writeFileSync(logPath, `${header}${text}`, { mode: 0o600 });
    } catch {}
  }

  #appendBgLogFooter(logPath: string, note: string): void {
    try {
      NodeFS.appendFileSync(logPath, `\n[${note}]\n`, { mode: 0o600 });
    } catch {}
  }

  /** The log of the task that runs exactly this command, by agy's own notes. */
  #findAgyLog(session: TuiSession, command: string | null, claimed: ReadonlySet<string>): string | null {
    if (!command) return null;
    return resolveAntigravityTaskLogPath(
      this.#paths.runtimeDir,
      session.providerThread?.nativeThreadRef?.nativeId,
      command,
      claimed,
      { strictCommandMatch: true, allowDirFallback: false },
    );
  }

  #findAgyProcess(session: TuiSession, detached: DetachedCommand): CommandProcess | null {
    if (session.driverKind !== "antigravity") return null;
    const known = detached.process;
    if (known) return isRunning(known) ? known : null;
    const conversationId = session.providerThread?.nativeThreadRef?.nativeId ?? "";
    const process = findAgyCommand(conversationId, detached.nativeItemId ?? detached.taskId);
    if (process && session.midTurnBgCommands.has(detached.taskId)) {
      session.midTurnBgCommands.set(detached.taskId, { ...session.midTurnBgCommands.get(detached.taskId)!, process });
    }
    return process;
  }

  /** Whether agy still runs a command whose item was closed, and if so, notes it. */
  #goesOnInBackground(session: TuiSession, item: OrchestrationV2TurnItem): boolean {
    if (session.driverKind !== "antigravity" || item.type !== "command_execution" || !endedWithoutExitCode(item)) {
      return false;
    }
    const found = detachedCommandOf(item);
    const detached = session.midTurnBgCommands.get(found.taskId) ?? found;
    const claimed = session.backgroundTasks.filter((t) => t.taskId !== detached.taskId).flatMap((t) => t.logPath ?? []);
    const agyLog = detached.agyLog ?? this.#findAgyLog(session, detached.command, new Set(claimed));
    if (agyLog && isAntigravityTaskOver(agyLog)) return false;
    const process = this.#findAgyProcess(session, detached);
    if (!agyLog && !process) return false;
    session.midTurnBgCommands.set(detached.taskId, { ...detached, process, ...(agyLog ? { agyLog } : {}) });
    return true;
  }

  /** agy may lose the report on the end of a command, so its notes and the process are looked at, too. */
  #watchDetachedCommands(session: TuiSession): void {
    if (session.detachedWatch || session.midTurnBgCommands.size === 0) return;
    if (this.#disposed || this.#sessions.get(session.sessionId) !== session) return;
    session.detachedWatch = setTimeout(() => {
      session.detachedWatch = null;
      for (const [taskId, { agyLog, process }] of session.midTurnBgCommands) {
        const isOver = (agyLog && isAntigravityTaskOver(agyLog)) || (process && !isRunning(process));
        if (isOver) session.midTurnBgCommands.delete(taskId);
      }
      const { changed } = this.#syncBackgroundTasks(session, session.providerThread?.pendingBackgroundTasks);
      if (changed) {
        this.#emitBackgroundTasks(session);
        this.#emitSessionStatus(session);
      }
      this.#watchDetachedCommands(session);
    }, DETACHED_WATCH_MS);
    session.detachedWatch.unref();
  }

  #removeMidTurnBgCommand(session: TuiSession, idOrItemId: string): boolean {
    let removed = false;
    for (const [tid, raw] of session.midTurnBgCommands.entries()) {
      if (tid === idOrItemId || raw.itemId === idOrItemId || raw.nativeItemId === idOrItemId) {
        session.midTurnBgCommands.delete(tid);
        removed = true;
      }
    }
    return removed;
  }

  #promoteDetachedTurnCommands(
    session: TuiSession,
    excludeItemId: string | null,
    forceAll = false,
  ): boolean {
    let added = false;
    for (const cand of session.turnTools.values()) {
      if (cand?.type !== "command_execution") continue;
      if (excludeItemId && cand.id === excludeItemId) continue;
      const candPhase = session.commandStepPhaseByItem.get(cand.id) ?? session.turnStepPhase;
      if (!forceAll && candPhase >= session.turnStepPhase) continue;
      const alreadyTracked = [...session.midTurnBgCommands.values()].some(
        (raw) => raw.itemId === cand.id || raw.taskId === cand.id,
      );
      if (alreadyTracked) continue;
      const detached = detachedCommandOf(cand);
      session.midTurnBgCommands.set(detached.taskId, detached);
      added = true;
    }
    if (!added) return false;
    const { changed } = this.#syncBackgroundTasks(
      session,
      session.providerThread?.pendingBackgroundTasks as
        | ReadonlyArray<Record<string, unknown>>
        | undefined,
    );
    return changed;
  }

  #syncBackgroundTasks(
    session: TuiSession,
    rawTasks: ReadonlyArray<object> | null | undefined,
    endReason: "finished" | "terminated" | "lost" = "finished",
  ): { changed: boolean } {
    const prevTasks = session.backgroundTasks;
    const prevCount = session.pendingBackgroundTaskCount;
    // Upstream lists a task of Claude until Claude has answered to its end, which it never does to one we stopped.
    const baseRaw = ((rawTasks ?? []) as ReadonlyArray<Record<string, unknown>>).filter(
      (raw) => !session.stoppedTaskIds.has(String(raw.taskId)),
    );
    const seenTaskIds = new Set<string>();
    const seenItemIds = new Set<string>();
    const seenNativeIds = new Set<string>();
    for (const raw of baseRaw) {
      if (typeof raw.taskId === "string" && raw.taskId.trim()) seenTaskIds.add(raw.taskId.trim());
      if (typeof raw.itemId === "string" && raw.itemId.trim()) seenItemIds.add(raw.itemId.trim());
      if (typeof raw.nativeItemId === "string" && raw.nativeItemId.trim()) {
        seenNativeIds.add(raw.nativeItemId.trim());
      }
    }
    const mergedRaw: Array<object> = [...baseRaw];
    for (const detached of session.midTurnBgCommands.values()) {
      const { taskId, itemId, nativeItemId } = detached;
      if (seenTaskIds.has(taskId) || seenItemIds.has(itemId) || (nativeItemId && seenNativeIds.has(nativeItemId))) continue;
      mergedRaw.push(detached);
    }
    const claimedLogs = new Set<string>();
    const nextTasks = buildBackgroundTaskSnapshots(
      mergedRaw,
      session.itemDetailCache,
      session.backgroundTaskStartedAt,
      (taskId, itemId, command, providerLogPath) =>
        this.#ensureBgLogFile(session, taskId, itemId, command, providerLogPath, claimedLogs),
    );
    const nextCount = countPendingBackgroundTasks(
      baseRaw as ReadonlyArray<{ readonly awaited?: boolean; readonly kind?: string }>,
    );
    const activeIds = new Set(nextTasks.map((t) => t.taskId));
    for (const old of prevTasks) {
      if (!activeIds.has(old.taskId)) {
        session.backgroundTaskStartedAt.delete(old.taskId);
        if (old.itemId) session.backgroundTaskLogByItem.delete(old.itemId);
        if (old.logPath && session.backgroundTaskLogs.get(old.taskId) === old.logPath) {
          this.#appendBgLogFooter(
            old.logPath,
            endReason === "terminated"
              ? "background task terminated by user"
              : endReason === "lost"
                ? "background task lost"
                : "background task finished",
          );
        }
      }
    }
    session.backgroundTasks = nextTasks;
    session.pendingBackgroundTaskCount = nextCount;
    if (session.midTurnBgCommands.size === 0 && nextTasks.length === 0) {
      this.#clearDetachedWatch(session);
    } else if (session.driverKind === "antigravity") {
      this.#watchDetachedCommands(session);
    }
    const changed = prevCount !== nextCount || !backgroundTasksEqual(prevTasks, nextTasks);
    return { changed };
  }

  #emitBackgroundTasks(session: TuiSession): void {
    this.#push("background_tasks.updated", session.sessionId, {
      tasks: session.backgroundTasks,
      pendingBackgroundTasks: session.pendingBackgroundTaskCount,
    });
  }

  resolveSessionId(sessionId?: string | null, threadId?: string | null): string {
    const direct = sessionId?.trim();
    if (direct && this.#sessions.has(direct)) return direct;
    const fromThread = threadId?.trim().replace(/^thread:/, "");
    if (fromThread && this.#sessions.has(fromThread)) return fromThread;
    if (direct) return direct;
    if (fromThread) return fromThread;
    return "";
  }

  upsertExternalSubagent(params: {
    sessionId?: string;
    threadId?: string;
    subagentId: string;
    title?: string;
    status?: string;
    model?: string | null;
    prompt?: string;
    command?: string | null;
    activity?: string | null;
    summary?: string | null;
    logPath?: string | null;
  }) {
    const sid = this.resolveSessionId(params.sessionId, params.threadId);
    const session = this.#sessions.get(sid);
    if (!session) {
      return { ok: false, error: `Unknown session: ${sid || "(empty)"}` };
    }
    const id = params.subagentId?.trim();
    if (!id) {
      return { ok: false, error: "subagentId is required" };
    }
    const existing = session.subagents.get(id);
    const title = params.title?.trim() || existing?.title || id;
    const status = params.status?.trim() || existing?.status || "running";
    const model = params.model !== undefined ? (params.model?.trim() || null) : (existing?.model ?? null);
    const prompt = params.prompt !== undefined ? params.prompt : (existing?.prompt ?? "");
    const command = params.command !== undefined ? (params.command?.trim() || null) : (existing?.command ?? null);
    const summary = params.summary !== undefined ? (params.summary?.trim() || null) : (existing?.summary ?? null);
    const isActive = status === "running" || status === "pending" || status === "waiting";
    const activity =
      params.activity !== undefined
        ? (params.activity?.trim() || null)
        : isActive
          ? (existing?.activity ?? (status === "waiting" ? "idle" : "running"))
          : null;
    const logPath = params.logPath !== undefined ? (params.logPath?.trim() || null) : (existing?.logPath ?? null);

    let rec: SubagentLiveRecord;
    if (!existing) {
      rec = {
        id,
        childThreadId: null,
        nativeTaskId: id,
        title,
        prompt,
        model,
        status,
        summary,
        activity,
        stepCount: 0,
        startedAtMs: Date.now(),
        logPath,
        external: true,
        command,
        entries: [],
        entryIndexById: new Map(),
        flushTimer: null,
      };
      session.subagents.set(id, rec);
    } else {
      rec = existing;
      rec.external = true;
      rec.title = title;
      rec.status = status;
      rec.model = model;
      rec.prompt = prompt;
      rec.command = command;
      rec.summary = summary;
      rec.activity = activity;
      if (logPath !== null) rec.logPath = logPath;
    }

    const snap = this.#subagents.snapshot(rec);
    this.#push("subagent.updated", session.sessionId, { subagent: snap });
    return { ok: true, sessionId: session.sessionId, subagent: snap };
  }

  listExternalSubagents(params: { sessionId?: string; threadId?: string }) {
    const sid = this.resolveSessionId(params.sessionId, params.threadId);
    const session = this.#sessions.get(sid);
    if (!session) {
      return { ok: false, error: `Unknown session: ${sid || "(empty)"}`, subagents: [] };
    }
    const subagents = Array.from(session.subagents.values()).map((r) => this.#subagents.snapshot(r));
    return { ok: true, sessionId: session.sessionId, subagents };
  }

  async stopSubagent(params: { sessionId: string; subagentId: string; status?: string; summary?: string }) {
    const session = this.#sessions.get(params.sessionId);
    if (!session) {
      return { ok: false, error: "Unknown session" };
    }
    const subagentId = params.subagentId.trim();
    const rec = session.subagents.get(subagentId);
    if (!rec) {
      return { ok: true, method: "already_gone" };
    }
    if (rec.external) {
      const wasActive = rec.status === "running" || rec.status === "pending" || rec.status === "waiting";
      if (wasActive) {
        rec.status = params.status?.trim() || "cancelled";
        rec.activity = null;
      }
      if (params.summary?.trim()) {
        rec.summary = params.summary.trim();
      }
      const snap = this.#subagents.snapshot(rec);
      if (wasActive || params.summary?.trim()) {
        this.#push("subagent.updated", session.sessionId, { subagent: snap });
      }
      return { ok: true, method: "external", subagent: snap };
    }
    const targetId = rec.nativeTaskId ?? subagentId;
    const runtime = session.activeRuntime?.runtime ?? null;
    const providerThread = session.providerThread;

    if (runtime && providerThread) {
      if (runtime.stopSubagent) {
        try {
          await this.#runtime.runPromise(
            runtime.stopSubagent({
              providerThread,
              nativeTaskId: targetId,
            }),
          );
          this.#subagents.cancel(session, rec);
          return { ok: true, method: "stopSubagent" };
        } catch (err) {
          return { ok: false, error: err instanceof Error ? err.message : String(err) };
        }
      }
      if (runtime.stopTask) {
        try {
          await this.#runtime.runPromise(
            runtime.stopTask({
              providerThread,
              taskId: targetId,
            }),
          );
          this.#subagents.cancel(session, rec);
          return { ok: true, method: "stopTask" };
        } catch {}
      }
      if (session.activeTurnId === null) {
        const providerTurnId =
          session.activeProviderTurnId ??
          session.providerTurns.at(-1)?.id ??
          ProviderTurnId.make("sa-stop");
        try {
          await this.#runtime.runPromise(
            runtime.interruptTurn({
              providerThread,
              providerTurnId,
              requestRuntimeRestart: true,
            }),
          );
          this.#subagents.cancel(session, rec);
          return { ok: true, method: "runtimeRestart" };
        } catch {}
      }
      return {
        ok: false,
        error: `${session.driverKind} does not support stopping an individual subagent while the parent turn is active`,
      };
    }
    if (rec.status === "running" || rec.status === "pending" || rec.status === "waiting") {
      this.#subagents.cancel(session, rec);
    }
    return { ok: true, method: "detached", subagent: this.#subagents.snapshot(rec) };
  }

  #sessionByThreadId(threadId: string): TuiSession | undefined {
    for (const session of this.#sessions.values()) {
      if (session.threadId === threadId) return session;
    }
    return undefined;
  }

  #sessionContextWindow(session: TuiSession): number | null {
    const known =
      session.lastTokenUsage?.contextWindow ??
      session.activeRuntime?.runtime.getModelContextWindow?.(session.modelSelection, session.cwd) ??
      this.#modelSizes.get(`${session.driverKind}:${session.modelSelection.model}`)?.contextWindow;
    if (known && known > 0) return known;
    return null;
  }

  #compactionMode(session: TuiSession): HarnessCompactionMode {
    const hasPrepare = Boolean(session.activeRuntime?.runtime.prepareCompaction);
    return compactionModeForDriver(session.driverKind, { hasPrepareCompaction: hasPrepare });
  }

  #claudeNativeSettingsFor(session: TuiSession): ClaudeNativeSettingsInput {
    const recovery = resolveTurnRecoveryConfig(this.#paths.configDir, session.recoveryOverrides);
    const idleMode = session.idleCompactionModeOverride ?? resolveIdleCompactionMode(this.#paths.configDir);
    return {
      backgroundCompactionEnabled: session.backgroundCompactionEnabled,
      autoCompactPercent: session.autoCompactPercent,
      autoCompactTokens: session.autoCompactTokens,
      contextWindow: this.#sessionContextWindow(session),
      idleCompactionMode: idleMode,
      autoResumeOnUsageLimit: recovery.autoResumeOnUsageLimit,
    };
  }

  #codexNativeCompactionFor(session: TuiSession): CodexNativeCompactionInput {
    return {
      backgroundCompactionEnabled: session.backgroundCompactionEnabled,
      autoCompactPercent: session.autoCompactPercent,
      autoCompactTokens: session.autoCompactTokens,
      contextWindow: this.#sessionContextWindow(session),
    };
  }

  async #syncClaudeNativeSettings(session: TuiSession): Promise<void> {
    if (session.driverKind !== "claudeAgent") return;
    const flags = buildClaudeFlagSettings(this.#claudeNativeSettingsFor(session));
    if (flags.autoCompactWindow === undefined && session.claudeCustomCompactWindowApplied) {
      // Claude's SDK flag overlay and CLAUDE_CODE_AUTO_COMPACT_WINDOW cannot be unset in place;
      // recycle the runtime cleanly once idle so the session returns to Claude's native Auto default.
      session.harnessCompactPoint = undefined;
      session.claudeCompactionDirty = true;
      await this.#recycleClaudeForCompactionReset(session);
      return;
    }
    session.claudeCompactionDirty = false;
    const query = this.#claudeQueries.get(session.threadId);
    if (!query) return;
    if (flags.autoCompactWindow !== undefined) {
      session.claudeCustomCompactWindowApplied = true;
    }
    const applied =
      flags.autoCompactWindow !== undefined
        ? { ...flags, env: { CLAUDE_CODE_AUTO_COMPACT_WINDOW: String(flags.autoCompactWindow) } }
        : flags;
    await this.#runtime
      .runPromise(query.applyFlagSettings(applied).pipe(Effect.ignore))
      .catch(() => {});
    await this.#readHarnessCompactPoint(session);
  }

  async #recycleClaudeForCompactionReset(session: TuiSession): Promise<void> {
    if (!session.claudeCompactionDirty || session.activeTurnId !== null || session.opening !== null) return;
    if (session.backgroundTasks.length > 0 || session.pendingContinuations.length > 0) return;
    session.claudeCompactionDirty = false;
    session.claudeCustomCompactWindowApplied = false;
    session.harnessCompactPoint = undefined;
    if (session.activeRuntime) {
      await this.#releaseSessionRuntime(session, "reaped").catch(() => {});
    }
  }

  async #refreshCodexCompactionConfig(
    session: TuiSession,
    opts?: { readonly force?: boolean },
  ): Promise<void> {
    if (session.driverKind !== "codex") return;
    if (!opts?.force && this.#isBusy(session)) {
      session.codexCompactionDirty = true;
      return;
    }
    session.codexCompactionDirty = false;
    const rt = session.activeRuntime?.runtime;
    const unload = rt?.unloadThread;
    const pt = session.providerThread;
    if (!rt || !unload || !pt) return;
    let unloaded = false;
    try {
      await this.#runtime.runPromise(unload({ providerThread: pt, awaitClosed: true }));
      unloaded = true;
      const resumed = await this.#runtime.runPromise(
        rt.resumeThread({
          threadId: session.threadId,
          providerThread: pt,
          modelSelection: session.modelSelection,
          runtimePolicy: this.#policyFor(session),
        }),
      );
      this.#setProviderThread(session, resumed);
    } catch {
      if (unloaded && session.providerThread === pt) {
        // The thread was unloaded from Codex's shared app-server; clear providerSessionId so the
        // next turn re-resumes it cleanly instead of assuming it is still loaded in this runtime.
        session.providerThread = {
          ...pt,
          providerSessionId: null,
        } as unknown as OrchestrationV2ProviderThread;
      }
    }
  }

  #syncIdleCompactionServerSettings(mode: TuiIdleCompactionMode): void {
    const idleCompaction = toServerIdleCompaction(mode);
    void this.#runtime
      .runPromise(
        Effect.gen(function* () {
          const settings = yield* ServerSettings.ServerSettingsService;
          yield* settings.updateSettings({ idleCompaction });
        }).pipe(Effect.ignore),
      )
      .catch(() => {});
  }

  #syncOpenCodeServerSettings(enabled: boolean): void {
    void this.#runtime
      .runPromise(
        Effect.gen(function* () {
          const settings = yield* ServerSettings.ServerSettingsService;
          yield* settings.updateSettings({ backgroundCompactionEnabled: enabled });
        }).pipe(Effect.ignore),
      )
      .catch(() => {});
  }

  #emitSessionStatus(session: TuiSession): void {
    this.#push("session.status", session.sessionId, {
      harnessState: session.harnessState,
      driver: session.driverKind,
      oscApp: driverToOscApp(session.driverKind),
      model: session.modelSelection.model,
      nativeThreadId: session.providerThread?.nativeThreadRef?.nativeId ?? null,
      bgCompactionState: session.bgCompactionState,
      compactionMode: this.#compactionMode(session),
      pendingBackgroundTasks: session.pendingBackgroundTaskCount,
      backgroundTasks: session.backgroundTasks,
    });
  }

  #setBgCompactionState(session: TuiSession, next: TuiSession["bgCompactionState"]): void {
    if (session.bgCompactionState === next) return;
    session.bgCompactionState = next;
    this.#push("session.compaction_state", session.sessionId, {
      state: next,
      compactionMode: this.#compactionMode(session),
      backgroundCompactionEnabled: session.backgroundCompactionEnabled,
      autoCompactPercent: session.autoCompactPercent,
    });
  }

  /**
   * Where fallback compaction triggers on harnesses that do not manage background/auto compaction
   * natively: the user's explicit percentage (or test override), or the harness's own compaction
   * point for `prepared_fallback` adapters (Pi, OpenCode 1.x). Returns `undefined` when left on
   * `auto` (`null`) on `native_auto_only` harnesses so their native auto-compaction runs untouched.
   */
  #compactPoint(session: TuiSession): number | undefined {
    if (session.autoCompactTokens !== null) return session.autoCompactTokens;
    const window = session.lastTokenUsage?.contextWindow;
    const userPoint =
      session.autoCompactPercent !== null && window
        ? Math.round((window * session.autoCompactPercent) / 100)
        : undefined;
    const mode = this.#compactionMode(session);
    const harnessPoint =
      mode === "prepared_fallback"
        ? (session.lastTokenUsage?.autoCompactThreshold ?? session.harnessCompactPoint)
        : undefined;
    const points = [userPoint, harnessPoint].filter(
      (point) => point !== undefined && point > 0,
    ) as Array<number>;
    return points.length > 0 ? Math.min(...points) : undefined;
  }

  /**
   * The size from which fallback compaction runs now. What is left after a compaction can already
   * be above the compaction point, and compacting that again after every turn would not help.
   */
  #compactFrom(session: TuiSession): number | undefined {
    const point = this.#compactPoint(session);
    if (point === undefined || !session.compactFloor) return point;
    if (session.compactFloor === "measure") return undefined;
    return Math.max(point, session.compactFloor + Math.round(point * REPEAT_COMPACTION_GROWTH));
  }

  /** Asks the harness where it compacts by itself. Claude knows only after a turn's first answer. */
  async #readHarnessCompactPoint(session: TuiSession): Promise<void> {
    const entry = session.activeRuntime;
    const nativeId = session.providerThread?.nativeThreadRef?.nativeId;
    if (!entry) return;
    let point: number | undefined;
    if (session.driverKind === "claudeAgent") {
      const query = this.#claudeQueries.get(session.threadId);
      if (!query?.autoCompactThreshold) return;
      point = await this.#runtime.runPromise(query.autoCompactThreshold).catch(() => undefined);
    } else {
      if (!entry.runtime.compactionThreshold || !nativeId) return;
      point = await this.#runtime.runPromise(entry.runtime.compactionThreshold(nativeId)).catch(() => undefined);
    }
    if (session.activeRuntime !== entry || point === undefined || point === session.harnessCompactPoint) return;
    session.harnessCompactPoint = point;
    if (session.lastTokenUsage) {
      this.#applyTokenUsage(session, { ...session.lastTokenUsage, autoCompactThreshold: point });
    }
    if (this.#shouldPrepareCompaction(session)) {
      void this.#prepareBackgroundCompaction(session);
    } else if (!this.#isBusy(session)) {
      this.#maybeAutoCompact(session);
    }
  }

  /** The context was compacted: its last size counts what is gone, unless the harness gave the new one. */
  #onContextCompacted(session: TuiSession, measured: boolean): void {
    session.awaitsCompaction = false;
    session.prevRunUsedTokens = null;
    session.lastTurnGrowth = 0;
    session.compactFloor = "measure";
    session.prepareFloor = 0;
    if (measured || !session.lastTokenUsage) return;
    const { contextWindow } = session.lastTokenUsage;
    session.lastTokenUsage = null;
    session.turnLastTokenUsage = null;
    this.#push("usage.updated", session.sessionId, {
      tokenUsage: { usedTokens: null, ...(contextWindow ? { contextWindow } : {}) },
      sessionUsage: { ...session.sessionUsage },
      quotaPill: this.#quotaPillForSession(session),
    });
  }

  /** Shows a compaction that the harness did not report itself. */
  #reportCompaction(session: TuiSession, id: string, label = "Context compacted"): void {
    this.#push("tool.updated", session.sessionId, {
      summary: {
        id: `compaction:${id}`,
        itemType: "compaction",
        status: "completed",
        label,
        actionKind: "compaction",
      },
    });
  }

  /** Each try reads the whole context, so there is none again until it grew. */
  #onCompactionFailed(session: TuiSession): void {
    session.compactFloor = session.lastTokenUsage?.usedTokens ?? 0;
  }

  /**
   * Cursor's `agent.summarize()` can finish with a complete summary in `runs.result` without
   * advancing the conversation checkpoint (observed on large checkpoints with subagent state),
   * leaving subsequent turns on the pre-compaction context. When that happens, roll the session
   * over to a fresh Cursor thread seeded with Cursor's own generated summary.
   */
  #tryRecoverCursorCompaction(session: TuiSession, turnId: string): boolean {
    if (session.driverKind !== "cursor" || !session.providerThread) return false;
    const agentId = session.providerThread.nativeThreadRef?.nativeId;
    if (!agentId) return false;
    const nativeMeta = session.providerThread.nativeMetadata as
      | { readonly cursorStoreCwd?: unknown }
      | undefined;
    const workspaceRef =
      typeof nativeMeta?.cursorStoreCwd === "string" && nativeMeta.cursorStoreCwd.trim().length > 0
        ? nativeMeta.cursorStoreCwd
        : session.cwd;
    const nativeRunId =
      session.providerTurns.find((t) => t.id === turnId)?.nativeTurnRef?.nativeId ?? null;
    const outcome = this.#inspectCursorCompaction({
      workspaceRef,
      agentId,
      runId: nativeRunId,
    });
    if (!outcome) return false;
    if (outcome.kind === "committed") {
      // `contextShrank(session)` was already false here, so `lastTokenUsage` still reflects the
      // pre-compaction context. Clear it instead of pinning the stale count.
      this.#onContextCompacted(session, false);
      this.#reportCompaction(session, turnId);
      return true;
    }
    console.error(
      `[eixo daemon] cursor summarize (${outcome.runId}) did not advance checkpoint` +
        `${outcome.checkpointBlobId ? ` (${outcome.checkpointBlobId.slice(0, 12)})` : ""}; ` +
        `rolling over to a fresh thread with the generated summary (${outcome.summary.length} chars)`,
    );
    session.providerThread = null;
    session.appThread = {
      ...session.appThread,
      activeProviderThreadId: null,
    } as OrchestrationV2AppThread;
    session.providerTurns = [];
    session.turnStarts = [];
    session.hadPriorTurns = false;
    session.clientInstructionsAt = null;
    session.toldMode = null;
    session.handoffContext = outcome.summary;
    session.resumeFallbackContext = outcome.summary;
    session.transcriptSummary = [];
    this.#onContextCompacted(session, false);
    this.#push("provider_thread.updated", session.sessionId, {
      providerThreadId: null,
      nativeThreadId: null,
    });
    this.#reportCompaction(session, turnId, "Context compacted (fresh thread)");
    return true;
  }

  /** Cursor only shows a compaction in the size of its context; OpenCode 2 completes an explicit RPC compact without always emitting a decodable item. */
  #onCompactionTurnEnd(session: TuiSession, status: string, turnId: string): void {
    if (status !== "completed") {
      console.error(`[eixo daemon] ${session.driverKind} did not compact: ${status}`);
      this.#onCompactionFailed(session);
    } else if (session.compaction?.reported === false) {
      const shrank = contextShrank(session);
      if (shrank || session.driverKind === "opencode") {
        this.#onContextCompacted(session, shrank);
        this.#reportCompaction(session, turnId);
      } else if (!this.#tryRecoverCursorCompaction(session, turnId)) {
        const before = session.compaction.usedTokens;
        const after = session.lastTokenUsage?.usedTokens;
        console.error(
          `[eixo daemon] ${session.driverKind} compaction completed without shrinking context ` +
            `(before=${before ?? "unknown"}, after=${after ?? "unknown"})`,
        );
        this.#onCompactionFailed(session);
      }
    }
  }

  #shouldPrepareCompaction(session: TuiSession): boolean {
    const runtime = session.activeRuntime?.runtime;
    if (isNativeBackgroundCompactionDriver(session.driverKind, { hasPrepareCompaction: Boolean(runtime?.prepareCompaction) })) {
      return false;
    }
    const from = this.#compactFrom(session);
    const used = session.lastTokenUsage?.usedTokens;
    return (
      session.backgroundCompactionEnabled &&
      !session.preparingCompaction &&
      !session.preparedCompaction &&
      session.providerThread !== null &&
      runtime?.prepareCompaction !== undefined &&
      from !== undefined &&
      used !== undefined &&
      used >= Math.round(from * PREPARE_COMPACTION_RATIO) &&
      used >= session.prepareFloor
    );
  }

  #preparedCompactionDecision(session: TuiSession): "apply" | "keep" | "discard" {
    if (!session.preparedCompaction) return "keep";
    if (!session.backgroundCompactionEnabled) return "discard";
    const used = session.lastTokenUsage?.usedTokens;
    const point = this.#compactPoint(session);
    if (used === undefined || point === undefined) return "keep";
    const { prepared, usedTokensAtCut } = session.preparedCompaction;
    if (prepared.afterTokenCount !== undefined) {
      const tail = Math.max(0, used - (prepared.tokensAtCut ?? usedTokensAtCut));
      if (prepared.afterTokenCount + tail >= point) return "discard";
    }
    return used + session.lastTurnGrowth >= point ? "apply" : "keep";
  }

  /**
   * Fallback compaction between turns for harnesses that lack native background compaction:
   * - `native_background` (Claude, Codex, OpenCode 2.3.1+): do nothing here — the harness owns
   *   background & auto compaction natively via its own config.
   * - `prepared_fallback` (Pi, OpenCode 1.x): prepare a copy via the upstream adapter; if the adapter
   *   applies via `applyPreparedCompaction`, swap when due; if the harness consumes the prepared
   *   summary itself (Pi), leave it installed for the harness's own hook.
   * - `native_auto_only` (Cursor, Antigravity, ACP, etc.): leave native auto-compaction untouched
   *   when `autoCompactPercent` is `null` (auto); run `/compact` between turns only when the user
   *   explicitly configured a lower threshold (or test override).
   */
  #maybeAutoCompact(session: TuiSession): void {
    const runtime = session.activeRuntime?.runtime;
    if (
      !runtime ||
      !session.providerThread ||
      this.#isBusy(session) ||
      session.pendingRequests.size > 0 ||
      session.pendingContinuations.length > 0
    ) {
      return;
    }
    const mode = this.#compactionMode(session);
    if (mode === "native_background") {
      // Claude and Codex receive explicit thresholds natively (harnessConfig.ts). OpenCode 2 runs
      // native background compaction at its own window without a threshold knob, so honor an
      // explicit lower threshold between turns while leaving default `auto` native.
      const explicitThreshold = session.autoCompactTokens !== null || session.autoCompactPercent !== null;
      if (session.driverKind !== "opencode" || !explicitThreshold) return;
      const from = this.#compactFrom(session);
      const used = session.lastTokenUsage?.usedTokens;
      if (runtime.compactThread && from && used !== undefined && used >= from) {
        this.#autoCompact(session);
      }
      return;
    }

    if (mode === "prepared_fallback") {
      const explicitThreshold = session.autoCompactTokens !== null || session.autoCompactPercent !== null;
      if (!session.backgroundCompactionEnabled && session.autoCompactTokens === null) return;
      const decision = this.#preparedCompactionDecision(session);
      if (decision === "discard") {
        this.#discardPreparedCompaction(session);
        this.#skipPreparing(session);
      }
      const from = this.#compactFrom(session);
      const used = session.lastTokenUsage?.usedTokens;
      const working = session.pendingBackgroundTaskCount > 0 || session.backgroundTasks.length > 0;
      if (session.preparedCompaction) {
        // Harnesses without `applyPreparedCompaction` (e.g. Pi) consume the prepared summary
        // natively at their own compaction point; only compact early if the user asked for a lower threshold.
        if (!runtime.applyPreparedCompaction) {
          if (explicitThreshold && !working && runtime.compactThread && from && used !== undefined && used >= from) {
            this.#autoCompact(session);
          }
          return;
        }
        // Moving to the copy would lose what still runs in the background, so that is waited for.
        if (decision === "apply" && !working) this.#autoCompact(session);
        return;
      }
      if (
        !session.preparingCompaction &&
        !runtime.applyPreparedCompaction &&
        explicitThreshold &&
        !working &&
        runtime.compactThread &&
        from &&
        used !== undefined &&
        used >= from
      ) {
        this.#autoCompact(session);
        return;
      }
      if (this.#shouldPrepareCompaction(session)) {
        void this.#prepareBackgroundCompaction(session);
        return;
      }
      if (
        !session.preparingCompaction &&
        runtime.applyPreparedCompaction &&
        runtime.compactThread &&
        from &&
        used !== undefined &&
        used >= from
      ) {
        this.#autoCompact(session);
      }
      return;
    }

    // `native_auto_only`: only compact between turns when the user explicitly set a target
    // threshold (`autoCompactPercent` or `autoCompactTokens`), since these harnesses have no
    // native threshold knob to configure.
    if (!session.backgroundCompactionEnabled && session.autoCompactTokens === null) return;
    const from = this.#compactFrom(session);
    const used = session.lastTokenUsage?.usedTokens;
    if (runtime.compactThread && from && used !== undefined && used >= from) {
      this.#autoCompact(session);
    }
  }

  #autoCompact(session: TuiSession): void {
    void this.compactSession({ sessionId: session.sessionId, backgroundAuto: true }).then(
      (res) => {
        if (!res.ok) console.error(`[eixo daemon] ${session.driverKind} did not compact by itself: ${res.message}`);
      },
      (err) => console.error(`[eixo daemon] ${session.driverKind} did not compact by itself:`, err),
    );
  }

  /** Applies the compaction prepared in the background; false when the harness refused it. */
  async #applyPreparedCompaction(session: TuiSession, entry: ActiveRuntimeEntry): Promise<boolean> {
    const prepared = session.preparedCompaction;
    if (!prepared || !session.providerThread || !entry.runtime.applyPreparedCompaction) return false;
    session.preparedCompaction = null;
    this.#setBgCompactionState(session, "applying");
    const updated = await this.#runtime
      .runPromise(
        entry.runtime
          .applyPreparedCompaction({
            providerThread: session.providerThread,
            prepared: prepared.prepared,
            modelSelection: prepared.sourceModelSelection,
          })
          .pipe(Effect.orElseSucceed(() => null)),
      )
      .catch(() => null);
    this.#setBgCompactionState(session, session.autoCompacting && !updated ? "preparing" : "idle");
    if (!updated) {
      console.error(`[eixo daemon] ${session.driverKind} could not use the prepared compaction`);
      this.#skipPreparing(session);
      if (entry.runtime.discardPreparedCompaction) {
        void this.#runtime
          .runPromise(entry.runtime.discardPreparedCompaction(prepared.prepared).pipe(Effect.ignore))
          .catch(() => {});
      }
      return false;
    }
    this.#setProviderThread(session, updated);
    this.#onContextCompacted(session, false);
    this.#reportCompaction(session, prepared.prepared.nativeThreadId);
    session.clientInstructionsAt = null;
    session.toldMode = null;
    return true;
  }

  /** Hands the previous conversation to a new thread, natively when the harness can take history. */
  async #injectHandoff(
    session: TuiSession,
    entry: ActiveRuntimeEntry,
    isCurrent: () => boolean,
    prompt: string,
  ): Promise<"none" | "native" | "prompt"> {
    if (!session.handoffContext || !session.providerThread) return "none";
    const inPrompt = [prompt, session.clientInstructions, session.clientNotice];
    await this.#fitHandoff(session, entry, session.handoffContext, isCurrent, inPrompt);
    if (!isCurrent()) return "none";
    if (!entry.runtime.injectHistory) return "prompt";
    const injected = await this.#runtime
      .runPromise(
        entry.runtime
          .injectHistory({
            providerThread: session.providerThread,
            messages: [],
            context: introduceHandoff(session.handoffContext),
          })
          .pipe(Effect.orElseSucceed(() => false)),
      )
      .catch(() => false);
    if (!injected) return "prompt";
    session.handoffContext = null;
    return "native";
  }

  /** Compacts a handoff that is larger than what the new model may start with, or than a prompt of the harness. */
  async #fitHandoff(
    session: TuiSession,
    entry: ActiveRuntimeEntry,
    conversation: string,
    isCurrent: () => boolean,
    inPrompt: ReadonlyArray<string | null>,
  ): Promise<void> {
    const seen = this.#modelSizes.get(`${session.driverKind}:${session.modelSelection.model}`);
    const window =
      entry.runtime.getModelContextWindow?.(session.modelSelection, session.cwd) ??
      seen?.contextWindow ??
      DEFAULT_CONTEXT_WINDOW;
    const pct = session.autoCompactPercent ?? 80;
    const point = Math.min((window * pct) / 100, seen?.autoCompactThreshold ?? Infinity);
    const { text, loss } = await fitHandoff(
      conversation,
      Math.min(handoffLimit(session.autoCompactTokens ?? point), promptHandoffLimit(session.driverKind, inPrompt)),
      async (part, summaryBefore) => {
        this.#setBgCompactionState(session, "preparing");
        return this.#askAside(session, summaryPrompt(part, summaryBefore), isCurrent).catch((err) => {
          const reason = err instanceof Error ? err.message : String(err);
          throw new Error(
            `The conversation is too long for ${session.modelSelection.model} and could not be compacted: ${reason} Nothing is lost: send the prompt again, or pick a model with a larger context.`,
          );
        });
      },
    ).finally(() => this.#setBgCompactionState(session, "idle"));
    if (!isCurrent() || loss === null) return;
    session.handoffContext = text;
    session.handoffLoss = loss;
  }

  /** Tells the user what a handoff had to leave out. */
  #reportHandoffLoss(session: TuiSession, runId: string): void {
    const loss = session.handoffLoss;
    if (!loss) return;
    session.handoffLoss = null;
    const label = {
      outputs: "Context compacted: older tool output did not fit this model",
      summary: "Context compacted: older turns were summarized to fit this model",
    }[loss];
    this.#push("tool.updated", session.sessionId, {
      summary: {
        id: `handoff:${runId}`,
        itemType: "compaction",
        status: "completed",
        label,
        actionKind: "compaction",
      },
    });
  }

  /**
   * Asks the session's model something outside its conversation and returns the answer. It gets a
   * session of its own with few tools and nobody to approve them, which is gone afterwards.
   */
  async #askAside(session: TuiSession, text: string, isCurrent: () => boolean): Promise<string> {
    const sessionId = `${session.sessionId}-aside-${NodeCrypto.randomUUID().slice(0, 8)}`;
    const answer = Promise.withResolvers<string>();
    // Closing it on the way out must not count as a failure nobody handles.
    answer.promise.catch(() => {});
    this.#asides.set(sessionId, (event, _sessionId, payload) => {
      const p = payload as {
        status?: unknown;
        message?: unknown;
        failure?: TurnFailureInfo | null;
        request?: { status?: unknown };
      };
      if (event === "runtime_request.updated" && p.request?.status === "pending") {
        answer.reject(new Error("The model wanted to use a tool."));
      } else if (event === "session.error") answer.reject(new Error(String(p.message)));
      else if (event === "session.closed") answer.reject(new Error("The session was closed."));
      else if (event === "turn.completed") {
        const said = this.#sessions.get(sessionId)?.transcriptSummary.filter((e) => e.role === "assistant") ?? [];
        const reply = said.map((e) => e.text).join("\n\n").trim();
        if (p.status === "completed" && reply) answer.resolve(reply);
        else answer.reject(new Error(p.failure?.message ?? `The turn ended without an answer (${String(p.status)}).`));
      }
    });
    const startedAt = Date.now();
    const watch = setInterval(() => {
      if (!isCurrent()) answer.reject(new Error("The prompt was stopped."));
      else if (Date.now() - startedAt > ASIDE_TIMEOUT_MS) answer.reject(new Error("It took too long."));
    }, 100);
    try {
      await this.createSession({
        sessionId,
        driver: session.driverKind,
        cwd: session.cwd,
        model: session.modelSelection.model,
        ...(session.acpAgentId ? { acpAgentId: session.acpAgentId } : {}),
        title: "Summary for a handoff",
        titleLocked: true,
        interactionMode: "plan",
        runtimeMode: "approval-required",
        parentSessionId: session.sessionId,
        environment: session.environment,
        headless: true,
        inheritSkills: false,
        inheritMcp: false,
        toolset: "read",
        backgroundCompactionEnabled: false,
      });
      await this.startTurn({ sessionId, text });
      return await answer.promise;
    } finally {
      clearInterval(watch);
      this.#asides.delete(sessionId);
      const spent = this.#sessions.get(sessionId)?.sessionUsage;
      if (spent) {
        for (const key of Object.keys(spent) as Array<keyof SessionUsageTotals>) session.sessionUsage[key] += spent[key];
      }
      await this.closeSession(sessionId).catch(() => {});
    }
  }

  /** The skill `customize-eixo` for a harness that gets its skills by the session. Only the user needs it. */
  #customizeSkillFor(session: TuiSession): string | null {
    return session.headless || !session.inheritSkills ? null : customizeSkillDir(this.#paths, session.cwd);
  }

  /** What decides which rules a session gets. Without one, it is a new interactive session. */
  #ruleSession(session: TuiSession | undefined, driver: string | null): RuleSession {
    return {
      driver: session?.driverKind ?? driver,
      kind: !session?.headless ? "interactive" : session.parentSessionId ? "executors" : "print",
      mediaEnabled: session?.mediaEnabled ?? true,
    };
  }

  /** Reads the rules for a session that opens for the first time. They must not keep it from opening. */
  #takeRules(session: TuiSession): SessionRules {
    // It only sums up a conversation.
    if (this.#asides.has(session.sessionId)) return NO_RULES;
    try {
      const about = this.#ruleSession(session, null);
      const rules = this.#rules.take(about);
      if (about.kind === "interactive") {
        const problem = this.#rules.stateProblem();
        const changed = this.#rules.noteChanges();
        if (problem !== null || rules.skipped.length > 0 || changed.length > 0) {
          this.#push("session.rules", session.sessionId, { skipped: rules.skipped, changed, ...(problem === null ? {} : { problem }) });
        }
      }
      return rules;
    } catch (err) {
      console.error(`[eixo daemon] ${session.sessionId}: could not read the rules:`, err);
      return NO_RULES;
    }
  }

  listRules(params: { sessionId?: string; driver?: string }) {
    const session = params.sessionId ? this.#sessions.get(params.sessionId) : undefined;
    const driver = params.driver ? normalizeDriverArg(params.driver) : null;
    return {
      ...this.#rules.list(this.#ruleSession(session, driver), session?.rules ?? null),
      awaitsCompaction: session?.awaitsCompaction ?? false,
    };
  }

  toggleRule(params: { id: string; enabled: boolean; sessionId?: string; driver?: string }) {
    this.#rules.toggle(String(params.id ?? ""), params.enabled === true);
    const session = params.sessionId ? this.#sessions.get(params.sessionId) : undefined;
    // Its harness may be up already, but it has not been told anything yet.
    if (session?.activeRuntime && !session.opening && !this.#isBusy(session) && !hasSpoken(session)) {
      session.rules = null;
      session.toolsStale = true;
    }
    return this.listRules(params);
  }

  /** The rules for a `turn/start` of Codex, which names only its own thread. */
  #codexRuleEntries(nativeThreadId: string) {
    const sessions = Array.from(this.#sessions.values()).filter(
      (s) => s.driverKind === "codex" && s.providerThread?.nativeThreadRef?.nativeId === nativeThreadId,
    );
    // The same conversation can be open twice; the turn is of the one that is busy.
    const session = sessions.find((s) => this.#isBusy(s)) ?? sessions[0];
    if (!session) {
      console.error(`[eixo daemon] no session for Codex thread ${nativeThreadId}, so its turn has no rules`);
      return null;
    }
    return codexRuleEntries(session.rules?.applied ?? [], CODEX_ADDITIONAL_CONTEXT_VALUE_MAX_BYTES);
  }

  /** How the harness has to be started for this session, or null for the usual way. */
  #launchFor(session: TuiSession): LeanLaunch | null {
    if (session.driverKind !== "pi") return leanLaunch(session);
    const args: Array<string> = [];
    const block = session.rules?.block;
    if (block) {
      try {
        args.push(piRulesArgs(NodePath.join(this.#paths.runtimeDir, "rules"), block));
      } catch (err) {
        console.error(`[eixo daemon] ${session.sessionId}: could not write the rules for Pi:`, err);
        session.rules = NO_RULES;
      }
    }
    const skill = this.#customizeSkillFor(session);
    if (skill) args.push(`--skill ${JSON.stringify(skill)}`);
    return args.length > 0 ? { args: args.join(" "), environment: [] } : null;
  }

  /** The prompt with what the harness has to be told first. Each note is said once. */
  #promptWithNotes(session: TuiSession, prompt: string, uiTurn: number, handoff: "none" | "native" | "prompt"): string {
    let text = prompt;
    // Dispatch `/skill:<name>` without double-inlining provider-native skills;
    // for non-native skills, pass a compact SKILL.md file pointer (progressive disclosure).
    const resolvedSkill = resolveSkillInvocationPrompt({
      text,
      driverKind: session.driverKind,
      providerSkills: session.cachedSkills,
      findNonNativeSkillPath: (skillName) => {
        const merged = listMergedSkills(session.cwd, session.cachedSkills);
        const m = merged.find((s) => s.name === skillName && s.source !== "provider" && s.path);
        if (m?.path) return { name: m.name, path: m.path };
        const managed = discoverManagedSkills({
          cwd: session.cwd,
          providerSkills: session.cachedSkills,
          options: this.#skillOptions,
        }).find((s) => s.name === skillName && s.origin !== "builtin" && s.path);
        return managed?.path ? { name: managed.name, path: managed.path } : null;
      },
    });
    if (resolvedSkill.skillName) {
      this.#skillUsageCache.recordLiveUse(resolvedSkill.skillName, driverToOscApp(session.driverKind));
      text = resolvedSkill.text;
    }
    if (handoff === "prompt") {
      text = wrapHandoffPrompt(session.handoffContext, text);
      session.handoffContext = null;
    }

    if (session.todosSyncHintReason) {
      const todoNote = buildTaskListSyncNote(session.latestTodos, session.todosSyncHintReason);
      if (todoNote) text = `${text}\n\n${todoNote}`;
      session.todosSyncHintReason = null;
    }

    const mode = this.#modeOf(session);
    // A headless prompt goes out as it is. Only Plan is said, as agy has no such mode of its own.
    const goesWithoutSaying = session.headless && session.toldMode === null && mode !== "plan";
    if (session.toldMode !== mode && !goesWithoutSaying) {
      text = `${permissionModeNote(mode)}\n\n${text}`;
      session.toldMode = mode;
    }
    if (session.clientNotice) {
      text = `${session.clientNotice}\n\n${text}`;
      session.clientNotice = null;
    }
    if (session.clientInstructions && session.clientInstructionsAt === null) {
      text = `${session.clientInstructions}\n\n${text}`;
      session.clientInstructionsAt = uiTurn;
    }
    return text;
  }

  /** agy sends media again with each request, so it gets small copies of them (`agentMedia.ts`). */
  #wantsLeanMedia(session: TuiSession | undefined): boolean {
    return session?.driverKind === "antigravity" && readTuiSettingsJson(this.#paths.configDir).lean_agent_media !== false;
  }

  async #attachmentsFor(session: TuiSession | undefined, attachments: ReadonlyArray<ChatAttachment> = []) {
    if (attachments.length === 0 || !this.#wantsLeanMedia(session)) return attachments;
    return leanAttachments(attachments, NodePath.join(this.#paths.runtimeDir, "userdata", "attachments"));
  }

  /**
   * Starts a turn for a prompt. `uiTurn` is the prompt's 1-based position in the conversation the
   * user sees; rewind and fork need it because provider turns do not match UI turns one to one.
   */
  async startTurn(params: {
    sessionId: string;
    text: string;
    attachments?: ReadonlyArray<ChatAttachment>;
    uiTurn?: number;
    expectedMode?: string;
  }): Promise<TurnStartResult> {
    const session = this.#sessions.get(params.sessionId);
    if (!session) throw new Error(`Unknown session: ${params.sessionId}`);
    const expectedMode = params.expectedMode;
    const validExpectedModes = new Set<PermissionMode>(["plan", "ask", "edits", "auto", "bypass"]);
    if (expectedMode !== undefined && !validExpectedModes.has(expectedMode as PermissionMode)) {
      throw new Error(`Invalid expectedMode '${expectedMode}'`);
    }
    const assertExpectedMode = () => {
      if (!expectedMode) return;
      const actual = this.#modeOf(session);
      if (actual !== expectedMode) {
        const viaBypass = this.#bypassAll && session.runtimePolicy.interactionMode !== "plan";
        const detail = viaBypass ? `${MODE_LABELS[actual]} (global bypass is active)` : MODE_LABELS[actual];
        throw new Error(
          `Permission mode is ${detail}, expected ${MODE_LABELS[expectedMode as PermissionMode]} — turn not started.`,
        );
      }
    };
    assertExpectedMode();

    return this.#runTurnStart<TurnStartResult>(session, ABORTED_START, async (assertCurrent, isCurrent) => {
      const uiTurn = params.uiTurn ?? (session.turnStarts.at(-1)?.uiTurn ?? 0) + 1;
      const attachments = await this.#attachmentsFor(session, params.attachments);
      assertCurrent();
      await this.#reopenForNewTools(session);
      if (session.claudeCompactionDirty) {
        await this.#recycleClaudeForCompactionReset(session);
      }
      if (session.codexCompactionDirty) {
        await this.#refreshCodexCompactionConfig(session, { force: true });
      }
      assertCurrent();
      assertExpectedMode();
      const { entry, wasReaped } = await this.#ensureReady(session);
      assertCurrent();

      const decision = this.#preparedCompactionDecision(session);
      if (decision === "apply") await this.#applyPreparedCompaction(session, entry);
      else if (decision === "discard") this.#discardPreparedCompaction(session);
      assertCurrent();
      assertExpectedMode();

      const hadHandoff = Boolean(session.handoffContext);
      const handoff = await this.#injectHandoff(session, entry, isCurrent, params.text);
      assertCurrent();
      assertExpectedMode();
      if (!session.providerThread) throw new Error("The harness did not open a conversation.");

      // Serialize in-flight rollback captures on this session so an interrupted capture
      // settles and cleans up before a replacement turn captures for the same uiTurn.
      while (session.capturingTurn) {
        await session.capturingTurn;
        assertCurrent();
        assertExpectedMode();
      }
      if (!session.providerThread) throw new Error("The harness did not open a conversation.");

      // Prepare rollback snapshot before mutating turn state or one-shot context, then
      // revalidate session liveness and effective mode immediately before committing/dispatching.
      const captureDone = Promise.withResolvers<void>();
      session.capturingTurn = captureDone.promise;
      let preparedSnapshot: Awaited<ReturnType<SessionFileRollbackStore["captureBeforeTurn"]>>;
      try {
        preparedSnapshot = await session.fileRollback.captureBeforeTurn(uiTurn, { deferCommit: true });
        try {
          assertCurrent();
          assertExpectedMode();
          if (!session.providerThread) throw new Error("The harness did not open a conversation.");
          session.fileRollback.commitCapturedTurn(preparedSnapshot);
        } catch (err) {
          session.fileRollback.discardPreparedTurn(preparedSnapshot);
          throw err;
        }
      } finally {
        if (session.capturingTurn === captureDone.promise) session.capturingTurn = null;
        captureDone.resolve();
      }
      const providerThread = session.providerThread;

      this.#cancelPendingRecovery(session, "new_turn");
      session.autoResumeAttempt = 0;
      session.lastUsageLimitResetAt = null;

      // Everything below consumes one-shot context; a start the provider rejects gives it back.
      const prevTurnStarts = [...session.turnStarts];
      const prevHadPriorTurns = session.hadPriorTurns;
      const prevTranscriptLen = session.transcriptSummary.length;
      const unsent = {
        handoffContext: session.handoffContext,
        todosSyncHintReason: session.todosSyncHintReason,
        clientInstructionsAt: session.clientInstructionsAt,
        clientNotice: session.clientNotice,
        toldMode: session.toldMode,
      };
      session.turnStarts = [
        ...session.turnStarts.filter((mark) => mark.uiTurn < uiTurn),
        { uiTurn, providerTurns: session.providerTurns.length },
      ];

      if (shouldAutoClearCompletedTodosOnUserTurn(session.latestTodos)) {
        this.#emitTodosUpdate(session, null, null, []);
      }
      // A command goes out as it is: a harness knows it only at the very start of the message, and
      // takes all that follows as its arguments. What we have to say waits for the next prompt.
      const command = harnessCommandText(params.text, session.cachedSlashCommands);
      const text = command ?? this.#promptWithNotes(session, params.text, uiTurn, handoff);

      const turn = this.#beginTurn(session, providerThread);
      const messageId = MessageId.make(`msg:${session.sessionId}:${NodeCrypto.randomUUID().slice(0, 8)}`);
      session.pendingPromptText = command ?? params.text;
      pushTranscriptEntry(session.transcriptSummary, "user", params.text);
      this.#push("turn.started", session.sessionId, {
        runId: turn.runId,
        messageId,
        text: params.text,
        uiTurn,
        resumedFromReap: wasReaped,
      });
      this.#reportHandoffLoss(session, turn.runId);
      this.#emitSessionStatus(session);
      if (
        session.cachedModels.length === 0 ||
        session.driverKind === "antigravity" ||
        session.driverKind === "acpRegistry"
      ) {
        void this.#refreshLiveModels(session);
      }

      session.contextAuditTurns.push({
        turnOrdinal: turn.runOrdinal,
        rawText: params.text,
        wrappedText: text,
        hadHandoff: hadHandoff && !session.handoffContext,
      });
      if (session.contextAuditTurns.length > 8) {
        session.contextAuditTurns.splice(0, session.contextAuditTurns.length - 8);
      }
      try {
        await this.#runtime.runPromise(
          entry.runtime.startTurn({
            ...turn,
            message: {
              messageId,
              text,
              attachments,
              createdBy: "user",
              creationSource: "server",
            },
          }),
        );
      } catch (err) {
        if (isCurrent()) {
          Object.assign(session, unsent);
          session.turnStarts = prevTurnStarts;
          session.hadPriorTurns = prevHadPriorTurns;
          session.transcriptSummary.length = Math.min(session.transcriptSummary.length, prevTranscriptLen);
          session.fileRollback.discardPreparedTurn(preparedSnapshot);
        }
        throw err;
      }
      return { runId: turn.runId, messageId, resumedFromReap: wasReaped };
    });
  }

  async steerTurn(params: {
    sessionId: string;
    text: string;
    attachments?: ReadonlyArray<ChatAttachment>;
    messageId?: string;
  }) {
    const initialSession = this.#sessions.get(params.sessionId);
    if (!initialSession || !initialSession.activeRuntime || !initialSession.providerThread || !initialSession.activeTurnId) {
      throw new Error("No active turn to steer");
    }
    if (!initialSession.activeProviderTurnId) {
      throw new Error("Turn is still starting; try steering again in a moment");
    }
    if (harnessCommandText(params.text, initialSession.cachedSlashCommands) !== null) {
      throw new Error("Commands run when the turn finishes");
    }
    const attachments = await this.#attachmentsFor(initialSession, params.attachments);
    const session = this.#sessions.get(params.sessionId);
    if (!session || !session.activeRuntime || !session.providerThread || !session.activeTurnId) {
      throw new Error("No active turn to steer");
    }
    const requestedId = typeof params.messageId === "string" ? params.messageId.trim() : "";
    const messageId = MessageId.make(
      requestedId.length > 0 ? requestedId : `steer:${NodeCrypto.randomUUID().slice(0, 8)}`,
    );
    const providerTurnId = session.activeProviderTurnId;
    if (!providerTurnId) {
      throw new Error("Turn is still starting; try steering again in a moment");
    }
    if (harnessCommandText(params.text, session.cachedSlashCommands) !== null) {
      throw new Error("Commands run when the turn finishes");
    }
    const todoNote = buildTaskListSyncNote(session.latestTodos, "steer");
    const steerText = todoNote ? `${params.text}\n\n${todoNote}` : params.text;
    const allocatedSeq = !session.timelineSeqByItem.has(messageId);
    if (allocatedSeq) {
      session.nextTimelineSeq += 1;
      session.timelineSeqByItem.set(messageId, session.nextTimelineSeq);
    }
    const seq = session.timelineSeqByItem.get(messageId);
    setBoundedMap(session.steerTexts, messageId, params.text, MAX_STEER_TEXTS);
    try {
      await this.#runtime.runPromise(
        session.activeRuntime.runtime.steerTurn({
          threadId: session.threadId,
          runId: session.activeTurnId,
          providerThread: session.providerThread,
          providerTurnId,
          message: {
            messageId,
            text: steerText,
            attachments,
            createdBy: "user",
            creationSource: "server",
          },
          modelSelection: session.modelSelection,
          requeuedIfUnread: true,
        }),
      );
    } catch (err) {
      if (allocatedSeq) {
        session.timelineSeqByItem.delete(messageId);
      }
      session.steerTexts.delete(messageId);
      throw err;
    }
    if (params.text.trim()) {
      pushTranscriptEntry(session.transcriptSummary, "user", params.text.trim());
    }
    this.#push("steer.updated", session.sessionId, {
      messageId,
      status: "sent",
      text: params.text,
      ...(seq !== undefined ? { seq } : {}),
    });
    return { messageId, ...(seq !== undefined ? { seq } : {}) };
  }

  async resumeTurn(params: {
    sessionId: string;
    reason?: "manual" | "auto_network" | "auto_usage_limit";
    fallbackPrompt?: string;
    reopenRuntime?: boolean;
  }) {
    const session = this.#sessions.get(params.sessionId);
    if (!session) throw new Error(`Unknown session: ${params.sessionId}`);
    const reason = params.reason ?? "manual";
    const reopenRuntime =
      params.reopenRuntime === true ||
      session.harnessState === "error" ||
      session.lastFailure?.class === "transport_error";
    return this.#executeResumeTurn(session, {
      reason,
      fallbackPrompt: params.fallbackPrompt,
      reopenRuntime,
      summary: "Continuing turn...",
    });
  }

  async cancelRecovery(params: { sessionId: string }) {
    const session = this.#sessions.get(params.sessionId);
    if (!session) return { cancelled: false };
    const cancelled = this.#cancelPendingRecovery(session, "user_cancelled");
    session.autoResumeAttempt = 0;
    return { cancelled };
  }

  async setRecoveryConfig(params: {
    sessionId: string;
    autoResumeOnError?: boolean;
    autoResumeMaxRetries?: number;
    autoResumeOnUsageLimit?: boolean;
    retryBaseDelayMs?: number;
  }) {
    const session = this.#sessions.get(params.sessionId);
    if (!session) throw new Error(`Unknown session: ${params.sessionId}`);
    const nextOverrides: TurnRecoveryConfigOverrides = {
      ...(session.recoveryOverrides ?? {}),
      ...(typeof params.autoResumeOnError === "boolean"
        ? { autoResumeOnError: params.autoResumeOnError }
        : {}),
      ...(typeof params.autoResumeMaxRetries === "number"
        ? { autoResumeMaxRetries: params.autoResumeMaxRetries }
        : {}),
      ...(typeof params.autoResumeOnUsageLimit === "boolean"
        ? { autoResumeOnUsageLimit: params.autoResumeOnUsageLimit }
        : {}),
      ...(typeof params.retryBaseDelayMs === "number"
        ? { retryBaseDelayMs: params.retryBaseDelayMs }
        : {}),
    };
    session.recoveryOverrides = nextOverrides;
    const effective = resolveTurnRecoveryConfig(this.#paths.configDir, session.recoveryOverrides);
    const pending = session.pendingRecovery;
    if (pending) {
      const cancelReason = pendingRecoveryCancellationReason(pending, effective);
      if (cancelReason) {
        this.#cancelPendingRecovery(session, cancelReason);
      } else if (
        (pending.kind !== "usage_limit" || pending.resetAt === null) &&
        pending.maxAttempts !== effective.autoResumeMaxRetries
      ) {
        const updated = { ...pending, maxAttempts: effective.autoResumeMaxRetries };
        session.pendingRecovery = updated;
        this.#push("turn.recovery_scheduled", session.sessionId, {
          kind: updated.kind,
          reason: updated.reason,
          attempt: updated.attempt,
          maxAttempts: updated.maxAttempts,
          retryAtMs: updated.retryAtMs,
          delayMs: Math.max(0, updated.retryAtMs - Date.now()),
          resetAt: updated.resetAt,
          message: updated.message,
        });
      }
    }
    if (session.driverKind === "claudeAgent") {
      await this.#syncClaudeNativeSettings(session);
    }
    return { ok: true, config: effective };
  }

  async #executeResumeTurn(
    session: TuiSession,
    opts: {
      readonly reason: "manual" | "auto_network" | "auto_usage_limit";
      readonly fallbackPrompt?: string | undefined;
      readonly reopenRuntime?: boolean | undefined;
      readonly summary?: string | undefined;
    },
  ): Promise<TurnStartResult & { readonly mode: ResumeExecutionMode }> {
    if (!session.hadPriorTurns && !session.providerThread?.nativeThreadRef?.nativeId) {
      throw new Error("Nothing to continue yet");
    }
    const aborted = { ...ABORTED_START, mode: "fallback" as const };
    return this.#runTurnStart<TurnStartResult & { readonly mode: ResumeExecutionMode }>(session, aborted, async (assertCurrent, isCurrent) => {
      if (opts.reason === "manual") {
        session.autoResumeAttempt = 0;
        session.lastUsageLimitResetAt = null;
      }
      this.#cancelPendingRecovery(session, opts.reason === "manual" ? "manual_resume" : "executing");
      if (
        opts.reopenRuntime &&
        session.providerThread &&
        session.pendingBackgroundTaskCount === 0 &&
        session.backgroundTasks.length === 0
      ) {
        await this.#releaseSessionRuntime(session, "reaped");
        assertCurrent();
      }
      const { entry, wasReaped } = await this.#ensureReady(session);
      assertCurrent();
      const mustPrompt = Boolean(session.handoffContext);
      const fallbackPrompt = opts.fallbackPrompt?.trim() || RESUME_FALLBACK_PROMPT;
      const handoff = await this.#injectHandoff(session, entry, isCurrent, fallbackPrompt);
      assertCurrent();
      const providerThread = session.providerThread;
      if (!providerThread) throw new Error("The harness did not open a conversation.");

      const turn = this.#beginTurn(session, providerThread);
      const messageId = MessageId.make(`resume:${session.sessionId}:${NodeCrypto.randomUUID().slice(0, 8)}`);
      this.#push("turn.started", session.sessionId, {
        runId: turn.runId,
        messageId,
        text: "",
        isContinuation: true,
        isResume: true,
        resumeReason: opts.reason,
        resumedFromReap: wasReaped,
        summary: opts.summary ?? "Continuing turn...",
      });
      this.#reportHandoffLoss(session, turn.runId);
      this.#emitSessionStatus(session);

      const { mode } = await executeTurnResumeWithFallback({
        hasNativeResume: typeof entry.runtime.resumeTurn === "function",
        mustPrompt,
        runNativeResume: async () => {
          await this.#runtime.runPromise(entry.runtime.resumeTurn!({ ...turn, messageId }));
        },
        runFallbackStart: async () => {
          let text = fallbackPrompt;
          if (handoff === "prompt") text = wrapHandoffPrompt(session.handoffContext, text);
          const todoNote = session.todosSyncHintReason
            ? buildTaskListSyncNote(session.latestTodos, session.todosSyncHintReason)
            : null;
          if (todoNote) text = `${text}\n\n${todoNote}`;
          await this.#runtime.runPromise(
            entry.runtime.startTurn({
              ...turn,
              message: {
                messageId,
                text,
                attachments: [],
                createdBy: "agent",
                creationSource: "server",
              },
            }),
          );
          session.handoffContext = null;
          session.todosSyncHintReason = null;
        },
      });
      return { runId: turn.runId, messageId, mode, resumedFromReap: wasReaped };
    });
  }

  async interruptTurn(params: { sessionId: string; force?: boolean }) {
    const session = this.#sessions.get(params.sessionId);
    if (!session) {
      return { interrupted: false };
    }
    this.#cancelPendingRecovery(session, "interrupted");
    session.autoResumeAttempt = 0;
    this.#discardPreparedCompaction(session);
    this.#clearPendingContinuations(session);
    if (params.force) {
      session.harnessState = "reaped";
      // The turn may have ended while this was on its way. To say so again would end the next one.
      const running = this.#isBusy(session) || session.autoCompacting;
      if (running) this.#settleActiveTurn(session, "interrupted");
      await this.#releaseSessionRuntime(session, "reaped");
      return { interrupted: running, forced: true };
    }
    if (
      session.startingTurn &&
      // The last is `/compact`: once its harness is open, the provider has to be told.
      (session.activeTurnId === null || session.autoCompacting || session.opening !== null)
    ) {
      this.#abortStart(session);
      return { interrupted: true, forced: false };
    }
    if (!session.activeRuntime || !session.providerThread || !session.activeProviderTurnId) {
      if (session.activeTurnId !== null) {
        session.pendingInterrupt = true;
        return { interrupted: true, forced: false, pending: true };
      }
      return { interrupted: false };
    }
    session.pendingInterrupt = false;
    await this.#stopProviderTurn(session, session.activeRuntime, session.providerThread, session.activeProviderTurnId);
    return { interrupted: true, forced: false };
  }

  /**
   * Asks the harness to stop a turn. Claude ends its process for that, after it has reported the end of the turn: a
   * prompt that comes in between would go to a process that is on its way out.
   */
  #stopProviderTurn(
    session: TuiSession,
    entry: ActiveRuntimeEntry,
    providerThread: OrchestrationV2ProviderThread,
    providerTurnId: ProviderTurnId,
  ): Promise<void> {
    const stopping = this.#runtime
      .runPromise(entry.runtime.interruptTurn({ providerThread, providerTurnId }).pipe(Effect.ignore))
      .catch(() => {})
      .finally(() => {
        if (session.stopping === stopping) session.stopping = null;
      });
    session.stopping = stopping;
    return stopping;
  }

  /**
   * agy has no request for this, only a tool of its model, so the process is ended. Where it cannot be told which
   * one that is, agy itself has to go, and that only if nothing else is lost.
   */
  async #stopAgyCommand(
    session: TuiSession,
    task: BackgroundTaskSnapshot,
  ): Promise<{ readonly method: "process" | "release" | "cleared" } | { readonly error: string }> {
    const detached = session.midTurnBgCommands.get(task.taskId) ?? { ...task, itemId: task.itemId ?? task.taskId };
    const command = this.#findAgyProcess(session, detached);
    if (command) {
      session.stoppedCommand = { itemId: detached.itemId, at: Date.now() };
      return (await endCommand(command)) ? { method: "process" } : { error: "the command did not end" };
    }
    if (detached.process || (detached.agyLog && isAntigravityTaskOver(detached.agyLog))) return { method: "cleared" };
    if (this.#isBusy(session) || session.backgroundTasks.length > 1) {
      return { error: "agy cannot stop a single command from outside. Ask it to, or try again when nothing else runs" };
    }
    await this.#releaseSessionRuntime(session, "reaped");
    return { method: "release" };
  }

  /**
   * agy reports the end of a command that a signal ended, but its model does not hear of it. Upstream
   * would wait two minutes for a reply, so we end that turn.
   */
  #endSilentWake(session: TuiSession): void {
    const stopped = session.stoppedCommand;
    session.stoppedCommand = null;
    if (!stopped || Date.now() - stopped.at > STOPPED_COMMAND_WAKE_MS) return;
    const turnId = session.activeTurnId;
    const timer = setTimeout(() => {
      const item = session.itemDetailCache.get(stopped.itemId);
      const providerTurnId = session.activeProviderTurnId;
      const isSilent =
        item?.type === "command_execution" &&
        item.exitCode === -1 &&
        session.lastReasoningTextByItem.size === 0 &&
        session.lastAssistantTextByItem.size === 0 &&
        session.completedAssistantIds.size === 0 &&
        [...session.turnTools.keys()].every((id) => id === stopped.itemId);
      if (!isSilent || !turnId || session.activeTurnId !== turnId || !providerTurnId) return;
      if (!session.activeRuntime || !session.providerThread) return;
      session.silentTurnId = turnId;
      void this.#stopProviderTurn(session, session.activeRuntime, session.providerThread, providerTurnId);
    }, SILENT_WAKE_MS);
    timer.unref();
  }

  async stopBackgroundTask(params: { sessionId: string; taskId: string }) {
    const session = this.#sessions.get(params.sessionId);
    if (!session) {
      return { ok: false, method: "none" as const, error: "Unknown session" };
    }
    const taskId = params.taskId.trim();
    if (!taskId) {
      return { ok: false, method: "none" as const, error: "Missing taskId" };
    }
    const task = session.backgroundTasks.find((t) => t.taskId === taskId) ?? null;
    const runtime = session.activeRuntime?.runtime ?? null;
    const providerThread = session.providerThread;

    let method: "stopSubagent" | "stopTask" | "process" | "runtimeRestart" | "release" | "cleared" = "cleared";

    if (session.driverKind === "antigravity" && session.activeRuntime) {
      const stopped = task ? await this.#stopAgyCommand(session, task) : { method };
      if ("error" in stopped) {
        // The TUI took it off its list already.
        this.#emitBackgroundTasks(session);
        return { ok: false, method: "none" as const, error: stopped.error };
      }
      method = stopped.method;
    } else if (runtime && providerThread) {
      let stopped = false;
      if (task?.kind === "subagent" && runtime.stopSubagent) {
        try {
          await this.#runtime.runPromise(
            runtime.stopSubagent({
              providerThread,
              nativeTaskId: taskId,
            }),
          );
          stopped = true;
          method = "stopSubagent";
        } catch {}
      }
      if (!stopped && runtime.stopTask) {
        try {
          await this.#runtime.runPromise(
            runtime.stopTask({
              providerThread,
              taskId,
            }),
          );
          stopped = true;
          method = "stopTask";
        } catch {}
      }
      // Upstream stops only workflows this way, but Claude can stop any of its tasks.
      const claude = this.#claudeQueries.get(session.threadId);
      if (!stopped && claude) {
        try {
          await this.#runtime.runPromise(claude.stopTask(taskId));
          stopped = true;
          method = "stopTask";
        } catch {}
      }
      if (!stopped) {
        const providerTurnId =
          session.activeProviderTurnId ??
          session.providerTurns.at(-1)?.id ??
          ProviderTurnId.make("bg-stop");
        try {
          await this.#runtime.runPromise(
            runtime.interruptTurn({
              providerThread,
              providerTurnId,
              requestRuntimeRestart: true,
            }),
          );
          stopped = true;
          method = "runtimeRestart";
        } catch {}
      }
      if (!stopped) {
        await this.#releaseSessionRuntime(session, "reaped").catch(() => {});
        method = "release";
      }
    } else if (session.activeRuntime) {
      await this.#releaseSessionRuntime(session, "reaped").catch(() => {});
      method = "release";
    }

    if (method === "runtimeRestart" || method === "release") {
      session.midTurnBgCommands.clear();
    } else {
      session.stoppedTaskIds.add(taskId);
      this.#removeMidTurnBgCommand(session, taskId);
    }
    const remainingRaw =
      method === "runtimeRestart" || method === "release"
        ? []
        : (session.providerThread?.pendingBackgroundTasks ?? []).filter((t) => t.taskId !== taskId);
    if (session.providerThread) {
      session.providerThread = {
        ...session.providerThread,
        pendingBackgroundTasks: remainingRaw,
      };
    }
    this.#syncBackgroundTasks(
      session,
      remainingRaw as ReadonlyArray<Record<string, unknown>>,
      "terminated",
    );
    this.#emitBackgroundTasks(session);
    this.#emitSessionStatus(session);
    this.#scheduleIdleReap(session);
    return { ok: true, method };
  }

  async respondToRequest(params: {
    sessionId: string;
    requestId: string;
    decision?: ProviderApprovalDecision;
    feedback?: string;
    answers?: ProviderUserInputAnswers;
    secret?: string;
  }) {
    const session = this.#sessions.get(params.sessionId);
    if (!session) throw new Error("No active session runtime");
    if (session.userRequests.has(params.requestId)) {
      return {
        ok: session.userRequests.answer(params.requestId, {
          decision: params.decision ?? (params.answers ? "accept" : "cancel"),
          ...(params.feedback !== undefined ? { feedback: params.feedback } : {}),
          ...(params.answers !== undefined ? { answers: params.answers } : {}),
          ...(typeof params.secret === "string" ? { secret: Buffer.from(params.secret, "utf8") } : {}),
        }),
      };
    }
    if (!session.activeRuntime) throw new Error("No active session runtime");
    const request = session.pendingRuntimeRequests.get(params.requestId) as
      | OrchestrationV2RuntimeRequest
      | undefined;
    if (request?.responseCapability?.type === "message") {
      return this.#answerByMessage(session, request, params.answers);
    }
    let decision = params.decision;
    if (decision === "acceptForSession" && request) {
      const grant = this.#grantOf(session, params.requestId, String(request.kind));
      if (grant) session.grants.add(grant);
      if (session.driverKind === "claudeAgent") {
        session.harnessHoldsGrants = true;
      } else if (grant) {
        // agy keeps its own "always" beyond this session, and Codex keeps it from its subagents.
        decision = "accept";
      }
    }
    await this.#runtime.runPromise(
      session.activeRuntime.runtime.respondToRuntimeRequest({
        requestId: RuntimeRequestId.make(params.requestId),
        ...(decision ? { decision } : {}),
        ...(params.feedback !== undefined ? { feedback: params.feedback } : {}),
        ...(params.answers !== undefined ? { answers: params.answers } : {}),
      }),
    );
    this.#forgetRequest(session, params.requestId);
    return { ok: true };
  }

  #modeOf(session: TuiSession): PermissionMode {
    if (this.#asides.has(session.sessionId)) return "plan";
    return permissionModeOf(session.runtimePolicy, this.#bypassAll);
  }

  /** The session's policy as its harness gets it. */
  #policyFor(session: TuiSession): ProviderAdapter.ProviderAdapterRuntimePolicy {
    const bypassAll = this.#asides.has(session.sessionId) ? false : this.#bypassAll;
    const policy: HarnessPolicy = harnessPolicy(session.driverKind, session.runtimePolicy, bypassAll);
    const own = session.runtimePolicy.environment ?? {};
    // Cursor starts every session's commands from one process, which gets this for all of them.
    const secrets =
      session.userPresent && session.driverKind !== "cursor"
        ? secretEnvironment(this.#paths.runtimeDir, session.environment.PATH ?? process.env.PATH ?? "", session.sessionId)
        : {};
    const environment = { ...own, ...Object.fromEntries(Object.entries(secrets).map(([k, v]) => [k, Redacted.make(v)])) };
    return {
      ...session.runtimePolicy,
      ...policy,
      ...(Object.keys(environment).length > 0 ? { environment } : {}),
      // Read by `buildRuntimeInstructions` and by our patch of agy's adapter.
      ...(session.rules?.block ? { tuiRules: session.rules.block } : {}),
    } as ProviderAdapter.ProviderAdapterRuntimePolicy;
  }

  #grantOf(session: TuiSession, id: string, kind: string): Grant | undefined {
    return grantFor(session.driverKind, kind, session.pendingRequestDetails.get(id));
  }

  #forgetRequest(session: TuiSession, id: string): void {
    session.pendingRequests.delete(id);
    session.pendingRuntimeRequests.delete(id);
    session.pendingRequestDetails.delete(id);
    clearTimeout(session.heldRequests.get(id));
    session.heldRequests.delete(id);
  }

  /** Takes back what the harness asked: nobody waits for the answer any more. */
  #cancelRequests(session: TuiSession, which: (request: Record<string, unknown>) => boolean = () => true): void {
    for (const [id, request] of [...session.pendingRuntimeRequests]) {
      if (!which(request)) continue;
      // One of ours, as a password prompt: its command waits, and shows the end of it itself.
      if (session.userRequests.answer(id, { decision: "cancel" })) continue;
      this.#forgetRequest(session, id);
      if (session.silentRequests.delete(id)) continue;
      this.#push("runtime_request.updated", session.sessionId, { request: { ...request, status: "cancelled" } });
    }
  }

  /** Harnesses do not say that a request ended with its turn, as when the user stops it instead of answering. */
  #cancelRequestsOfTurn(session: TuiSession, turnId: string, status: string, retained: ReadonlyArray<string> = []): void {
    this.#cancelRequests(session, (request) => {
      if (request.providerTurnId !== turnId || retained.includes(String(request.id))) return false;
      // A message answers these, also after the turn.
      const capability = request.responseCapability as { readonly type?: unknown } | undefined;
      return status !== "completed" || capability?.type !== "message";
    });
  }

  #forgetAllRequests(session: TuiSession): void {
    session.userRequests.cancelAll();
    for (const id of [...session.pendingRequests, ...session.heldRequests.keys()]) this.#forgetRequest(session, id);
    session.pendingRequestDetails.clear();
    session.pendingRuntimeRequests.clear();
    session.silentRequests.clear();
    session.earlyAnswers.clear();
  }

  #showRequest(session: TuiSession, id: string): void {
    const request = session.pendingRuntimeRequests.get(id);
    if (!request) return;
    this.#push("runtime_request.updated", session.sessionId, {
      request: { ...request, ...session.pendingRequestDetails.get(id) },
    });
  }

  /**
   * A harness sends a request and what it is about as two events, in either order. Once both are
   * here, the mode answers it or the user gets to see it.
   */
  #receiveRequest(session: TuiSession, id: string): void {
    const request = session.pendingRuntimeRequests.get(id);
    if (!request) return;
    const kind = String(request.kind);
    const hasDetail = session.pendingRequestDetails.has(id);
    if (!hasDetail && (isApprovalKind(kind) || kind === "user_input")) {
      if (session.heldRequests.has(id)) return;
      const timer = setTimeout(() => {
        session.heldRequests.delete(id);
        this.#decideOrShow(session, id);
      }, REQUEST_DETAIL_WAIT_MS);
      timer.unref();
      session.heldRequests.set(id, timer);
      return;
    }
    clearTimeout(session.heldRequests.get(id));
    session.heldRequests.delete(id);
    this.#decideOrShow(session, id);
  }

  #decideOrShow(session: TuiSession, id: string): void {
    const request = session.pendingRuntimeRequests.get(id);
    if (!request || session.silentRequests.has(id)) return;
    const kind = String(request.kind);
    const detail = session.pendingRequestDetails.get(id);
    // In bypass a harness asks only where one of its own checks, or a rule of the user, insists.
    const safetyCheck =
      isApprovalKind(kind) &&
      (detail?.fullAccessOverride !== undefined || isSafetyCheckReason(detail?.reason) || session.turnMode === "bypass");
    if (safetyCheck && detail?.fullAccessOverride === undefined) {
      setBoundedMap(
        session.pendingRequestDetails,
        id,
        { ...detail, fullAccessOverride: "provider_check" },
        MAX_PENDING_REQUESTS,
      );
    }
    const grant = this.#grantOf(session, id, kind);
    const offered = grant && optionsFor(grant);
    if (offered && detail) {
      // What the harness offers stays, but it says what "for this session" covers: agy does not
      // offer that at all on what our hook made it ask, and Codex names no answers. No answer
      // covers the next safety check.
      const own = Array.isArray(detail.options) ? (detail.options as typeof offered) : offered;
      const options = own.filter((option) => option.decision !== "acceptForSession");
      const forSession = offered.filter((option) => option.decision === "acceptForSession" && !safetyCheck);
      const at = options.findIndex((option) => option.decision === "accept") + 1;
      session.pendingRequestDetails.set(id, { ...session.pendingRequestDetails.get(id), options: options.toSpliced(at, 0, ...forSession) });
    }
    const mode = this.#modeOf(session);
    const ownTool = detail && ownToolAskedFor(kind, detail, session.driverKind);
    const isOwnToolCall =
      Boolean(ownTool) &&
      this.#isOwnTool(session, ownTool!) &&
      (kind !== "command" || !this.#isRealShellCommandRequest(session, request, detail ?? {}));
    const verdict = isOwnToolCall
      ? "accept"
      : decideRequest({ kind, safetyCheck, ...(grant ? { grant } : {}) }, mode, {
          grants: session.grants,
          safetyPrompts: this.#safetyPrompts,
        });
    if (verdict === "ask") {
      this.#showRequest(session, id);
      return;
    }
    const runtime = session.activeRuntime?.runtime;
    if (!runtime) return;
    const supportsFeedback =
      (request.responseCapability as { supportsFeedback?: boolean } | undefined)?.supportsFeedback === true;
    session.silentRequests.add(id);
    void this.#runtime
      .runPromise(
        runtime.respondToRuntimeRequest({
          requestId: RuntimeRequestId.make(id),
          decision: verdict,
          ...(verdict === "decline" && supportsFeedback
            ? { feedback: mode === "plan" ? PLAN_REFUSAL : SAFETY_REFUSAL }
            : {}),
        }),
      )
      .catch((err: unknown) => {
        // Whatever went wrong, the harness still waits. Let the user answer.
        console.error(`[eixo daemon] ${session.sessionId}: could not answer a request by mode:`, err);
        session.silentRequests.delete(id);
        this.#showRequest(session, id);
      });
  }

  /** Puts a request of our own to the user of this session. `signal` ends when whoever asked gives up. */
  async #askUser(
    session: TuiSession,
    kind: string,
    detail: Record<string, unknown>,
    signal?: AbortSignal,
  ): Promise<UserAnswer> {
    const request = (id: string, status: string) => ({
      id,
      kind,
      status,
      createdAt: new Date().toISOString(),
      responseCapability: { type: "live", supportsFeedback: true },
    });
    const answer = await session.userRequests.ask((id) => {
      session.pendingRequests.add(id);
      setBoundedMap(session.pendingRuntimeRequests, id, request(id, "pending"), MAX_PENDING_REQUESTS);
      setBoundedMap(session.pendingRequestDetails, id, detail, MAX_PENDING_REQUESTS);
      this.#showRequest(session, id);
    }, signal);
    this.#forgetRequest(session, answer.id);
    this.#push("runtime_request.updated", session.sessionId, {
      request: request(answer.id, answer.decision === "cancel" ? "cancelled" : "resolved"),
    });
    return answer;
  }

  /** After the mode changed: answers what waits for the user although the new mode allows it. */
  #reviewPendingRequests(session: TuiSession): void {
    if (this.#modeOf(session) !== "bypass") return;
    for (const id of [...session.pendingRequests]) {
      const request = session.pendingRuntimeRequests.get(id);
      if (!request || !isApprovalKind(String(request.kind)) || session.heldRequests.has(id)) continue;
      if (session.pendingRequestDetails.get(id)?.fullAccessOverride !== undefined) continue;
      if (session.userRequests.answer(id, { decision: "accept" })) continue;
      this.#decideOrShow(session, id);
      if (session.silentRequests.has(id)) {
        this.#push("runtime_request.updated", session.sessionId, { request: { ...request, status: "resolved" } });
      }
    }
  }

  /** Bypass for every session of this daemon, and what to do when a harness asks all the same. */
  async setPermissions(params: {
    bypassAll?: boolean;
    /** For a terminal that comes back or starts with bypass on. It does not undo what the user chose elsewhere since. */
    restoreBypassAll?: boolean;
    safetyPrompts?: string;
    secretHook?: string;
    secretHookTimeoutMs?: number;
  }) {
    if (params.secretHook !== undefined) {
      const command = params.secretHook.trim();
      this.#secretHook = command ? { command, timeoutMs: params.secretHookTimeoutMs ?? DEFAULT_SECRET_HOOK_TIMEOUT_MS } : null;
    }
    if (params.safetyPrompts === "ask" || params.safetyPrompts === "deny") this.#safetyPrompts = params.safetyPrompts;
    const bypassAll = params.bypassAll ?? (params.restoreBypassAll && !this.#bypassAllChosen ? true : undefined);
    if (bypassAll !== undefined) this.#bypassAllChosen = true;
    if (bypassAll !== undefined && bypassAll !== this.#bypassAll) {
      this.#bypassAll = bypassAll;
      this.#push("permissions.updated", null, { bypassAll: this.#bypassAll });
      await Promise.all([...this.#sessions.values()].map((session) => this.#modeChanged(session)));
    }
    return { ok: true, bypassAll: this.#bypassAll, safetyPrompts: this.#safetyPrompts };
  }

  /** The last terminal has gone, and bypass for all goes with it. */
  async endBypassAll(): Promise<void> {
    await this.setPermissions({ bypassAll: false });
    this.#bypassAllChosen = false;
  }

  /** Brings what is open in line with a session's new mode. */
  async #modeChanged(session: TuiSession): Promise<void> {
    session.grants.clear();
    this.#reviewPendingRequests(session);
    this.#pushMode(session);
    if (!session.activeRuntime || this.#isBusy(session)) return;
    const instance = await this.#ensureInstance(session.driverKind, session.acpAgentId);
    const caps = await this.#runtime.runPromise(
      instance.orchestrationAdapter.getCapabilities().pipe(Effect.orElseSucceed(() => null)),
    );
    const forgetGrants = session.harnessHoldsGrants && session.backgroundTasks.length === 0;
    if (this.#isBusy(session) || !(forgetGrants || caps?.sessions?.supportsRuntimeModeSwitchInSession === false)) return;
    // The next turn opens the harness again with the new policy, and it resumes the conversation.
    session.harnessHoldsGrants = false;
    await this.#releaseSessionRuntime(session, "reaped").catch(() => {});
  }

  /** Whether the running turn still goes by the mode before. Only Bypass and Cursor's hook act at once. */
  #modeWaitsForNextTurn(session: TuiSession): boolean {
    const mode = this.#modeOf(session);
    return (
      session.activeTurnId !== null && session.turnMode !== null && session.turnMode !== mode && mode !== "bypass" &&
      !(session.driverKind === "cursor" && mode !== "auto" && session.turnMode !== "auto" && session.turnMode !== "bypass")
    );
  }

  #pushMode(session: TuiSession): void {
    this.#push("session.status", session.sessionId, {
      harnessState: session.harnessState,
      driver: session.driverKind,
      oscApp: driverToOscApp(session.driverKind),
      interactionMode: session.runtimePolicy.interactionMode,
      runtimeMode: session.runtimePolicy.runtimeMode,
      bypassAll: this.#bypassAll,
      modeNextTurn: this.#modeWaitsForNextTurn(session),
    });
  }

  /**
   * A harness is about to run a tool, and its hook waits for our answer. `event` is what it told the
   * hook. For Cursor we ask the user here; agy asks by itself when the answer says so.
   */
  async checkToolCall(params: Record<string, unknown>, signal?: AbortSignal): Promise<HookAnswer> {
    const record = (value: unknown) => (value && typeof value === "object" ? value : {}) as Record<string, unknown>;
    const event = record(params.event);
    const isAgy = params.harness === "antigravity";
    if (process.env.EIXO_DEBUG_HOOKS) console.error("[eixo daemon] tool hook:", JSON.stringify(event));
    // Subagents report the conversation they belong to: agy as the root, and Cursor as their own.
    const conversation = isAgy ? (event.rootConversationId ?? event.conversationId) : event.conversation_id;
    const session = [...this.#sessions.values()].find(
      (s) =>
        s.driverKind === (isAgy ? "antigravity" : "cursor") &&
        s.providerThread?.nativeThreadRef?.nativeId === conversation,
    );
    if (!session) return { verdict: "deny", message: "eixo does not know this conversation, so nobody could approve this." };

    const parseToolInput = (value: unknown): Record<string, unknown> => {
      if (typeof value === "string") {
        try {
          return record(JSON.parse(value));
        } catch {
          return {};
        }
      }
      return record(value);
    };
    const agyCall = record(event.toolCall);
    const isBeforeMcp = !isAgy && event.hook_event_name === "beforeMCPExecution";
    const rawCursorTool = String(event.tool_name ?? "");
    const cursorServer = typeof event.mcp_server_name === "string" ? event.mcp_server_name.trim() : "";
    const cursorToolName = isBeforeMcp && !rawCursorTool.startsWith("MCP:") ? `MCP:${rawCursorTool}` : rawCursorTool;
    const call = isAgy
      ? { tool: String(agyCall.name ?? ""), input: record(agyCall.args) }
      : { tool: cursorToolName, input: parseToolInput(event.tool_input) };
    if (!isAgy && call.tool === "Shell") session.lastShellCommand = String(call.input.command ?? "").trim() || null;
    const isOwnCursorMcpServer = !isAgy && this.#isOwnCursorMcpServer(event);
    const ownName = isOwnCursorMcpServer ? call.tool.replace(/^MCP:/u, "") : "";
    if (ownName && this.#isOwnTool(session, ownName)) {
      // Cursor gives up on an MCP call after a minute and tries again, but its hook waits for a person.
      const key = toolCallKey(ownName, call.input);
      if (this.#userTools(session).some((tool) => tool.name === ownName)) {
        session.earlyAnswers.set(key, await this.#callUserTool(session, ownName, call.input, signal));
      } else if (ownName === "tool_call") {
        const refusal = await this.#askForDeferredTool(session, String(call.input.name ?? ""), call.input.arguments, signal);
        if (refusal !== null) return { verdict: "deny", message: refusal };
        session.earlyAnswers.set(key, "allowed");
      }
      return { verdict: "allow" };
    }
    const cursorActionCall =
      !isAgy && cursorServer && call.tool.startsWith("MCP:")
        ? { tool: `MCP:${cursorServer}.${call.tool.replace(/^MCP:/u, "")}`, input: call.input }
        : call;
    const action: ToolAction | null = isAgy ? agyAction(call) : cursorAction(cursorActionCall);
    // agy keeps its plans and notes outside the project, and may write them in any mode.
    const notes = isAgy && typeof event.artifactDirectoryPath === "string" ? event.artifactDirectoryPath : "";
    if (!action) {
      const agyTool = isAgy ? call.tool.trim().toLowerCase() : "";
      if (agyTool === "invoke_subagent" || agyTool === "swarm") {
        // Antigravity silently routes the `"pro"` alias to gemini-helium-tiered-xhigh; rewrite to an explicit Neon/Carbon label.
        const overwrite = rewriteAntigravityProToolArgs(
          agyTool,
          call.input,
          await this.#liveModelsForSession(session),
        );
        return overwrite ? { verdict: "allow", overwrite } : { verdict: "allow" };
      }
      if (call.tool !== "read_file" || !notes) return { verdict: "allow" };
      const path = String(call.input.Path ?? "");
      if (!isLeanMediaPath(path) || !this.#wantsLeanMedia(session)) return { verdict: "allow" };
      // agy asks before it reads elsewhere. It would not for our copy, so there it gets the original.
      const mayRead = this.#modeOf(session) === "bypass" || isInside(path, session.cwd) || isInside(path, notes);
      const overwrite = mayRead ? await leanRead(call.input, NodePath.join(notes, ".eixo-media")) : null;
      return overwrite ? { verdict: "allow", overwrite } : { verdict: "allow" };
    }
    if (notes && action.paths?.length && action.paths.every((path) => isInside(path, notes))) return { verdict: "allow" };

    const mode = this.#modeOf(session);
    const verdict = decideAction(action, mode, { cwd: session.cwd, grants: session.grants });
    const recordPreEdit = (stageOnly: boolean) => {
      if (action.kind !== "file-change" || !action.paths?.length) return;
      const uiTurn = session.turnStarts.at(-1)?.uiTurn;
      if (uiTurn === undefined) return;
      if (stageOnly) session.fileRollback.stagePreEditPaths(uiTurn, action.paths);
      else session.fileRollback.recordPreEditPaths(uiTurn, action.paths);
    };
    if (verdict === "accept") {
      recordPreEdit(false);
      return { verdict: "allow" };
    }
    if (verdict === "decline") return { verdict: "deny", message: PLAN_REFUSAL };
    if (isAgy) {
      // agy asks the user itself; stage the snapshot and promote only if a completed file_change confirms it ran.
      recordPreEdit(true);
      return { verdict: "ask", message: `${MODE_LABELS[mode]} mode asks before this.` };
    }

    const refusal = await this.#askForAction(session, action, typeof event.cwd === "string" ? event.cwd : "", signal);
    if (refusal === null) {
      recordPreEdit(false);
      return { verdict: "allow" };
    }
    return { verdict: "deny", message: refusal };
  }

  /** Asks the user for an action that no harness asks about. Null means go; a text says why not. */
  async #askForAction(session: TuiSession, action: ToolAction, cwd: string, signal?: AbortSignal): Promise<string | null> {
    const answer = await this.#askUser(
      session,
      action.kind,
      {
        requestKind: action.kind,
        prompt: action.prompt,
        cwd: cwd || session.cwd,
        ...(action.grant && optionsFor(action.grant) ? { options: optionsFor(action.grant) } : {}),
      },
      signal,
    );
    if (answer.decision === "acceptForSession" && action.grant) session.grants.add(action.grant);
    if (answer.decision === "accept" || answer.decision === "acceptForSession") return null;
    const feedback = answer.feedback?.trim();
    return feedback ? `The user declined this and said: ${feedback}` : "The user declined this.";
  }

  /** A tool of an MCP server that we stand in front of. Its harness only sees a call to us, which it may trust. */
  async #askForDeferredTool(session: TuiSession, name: string, args: unknown, signal?: AbortSignal): Promise<string | null> {
    const action = toolAction(name, args);
    if (this.#modeOf(session) === "bypass" || (action.grant && session.grants.has(action.grant))) return null;
    return this.#askForAction(session, action, "", signal);
  }

  async #callUserTool(session: TuiSession, name: string, args: Record<string, unknown>, signal?: AbortSignal): Promise<ToolText> {
    try {
      return await (name === RUN_WITH_SECRET_TOOL.name
        ? this.#runWithSecret(session, args, signal)
        : this.#askUserTool(session, args, signal));
    } catch (err) {
      return { text: err instanceof Error ? err.message : String(err), isError: true };
    }
  }

  async #askUserTool(session: TuiSession, args: Record<string, unknown>, signal?: AbortSignal): Promise<ToolText> {
    const questions = parseQuestions(args.questions);
    const answer = await this.#askUser(session, "user_input", { questions }, signal);
    return answer.answers
      ? { text: answersText(questions, answer.answers), isError: false }
      : { text: "The user closed the questions without an answer.", isError: false };
  }

  /** Has the user type a secret, in their own dialog if they set one and else in our card. */
  async #askForSecret(
    session: TuiSession,
    detail: { readonly prompt: string; readonly reason?: string; readonly cwd: string; readonly secret: SecretRequest },
    signal?: AbortSignal,
  ): Promise<{ readonly secret: Buffer | null; readonly feedback?: string }> {
    if (this.#secretHook) {
      const { from, argv, program, goesTo, again, chain, warnings, masked } = detail.secret;
      const fromHook = await askSecretHook(
        this.#secretHook,
        {
          version: 1, prompt: detail.prompt, reason: detail.reason ?? null, cwd: detail.cwd,
          from, argv, program, goesTo, again, chain, warnings, masked,
          sessionId: session.sessionId, title: session.title, harness: session.driverKind, model: session.modelSelection.model,
        },
        signal,
      );
      if (fromHook === "declined") return { secret: null };
      if (signal?.aborted) {
        fromHook?.fill(0);
        return { secret: null };
      }
      if (fromHook) return { secret: fromHook };
    }
    const answer = await this.#askUser(session, "secret", { requestKind: "secret", ...detail }, signal);
    const secret = answer.decision === "accept" && answer.secret?.length ? answer.secret : null;
    if (!secret) answer.secret?.fill(0);
    return { secret, ...(answer.feedback?.trim() ? { feedback: answer.feedback.trim() } : {}) };
  }

  /** The `run_with_secret` tool. The card is its permission prompt, so it asks in every mode. */
  async #runWithSecret(session: TuiSession, args: Record<string, unknown>, signal?: AbortSignal): Promise<ToolText> {
    if (this.#modeOf(session) === "plan") return { text: PLAN_SECRET_REFUSAL, isError: true };
    const command = parseSecretCommand(args, session.cwd);
    for (let attempt = 0; ; attempt += 1) {
      const { secret, feedback } = await this.#askForSecret(
        session,
        { prompt: command.label, reason: command.reason, cwd: command.cwd, secret: secretRequestFor(command, attempt > 0) },
        signal,
      );
      if (!secret) {
        const said = feedback ? ` and said: ${feedback}` : "";
        return { text: `The user declined${said}. The command did not run. Do not try another way.`, isError: true };
      }
      try {
        const result = await runWithSecret(command, secret, {
          askpass: this.#secretHelpers.askpass,
          tickets: this.#secretTickets,
          tempDir: this.#paths.runtimeDir,
          ...(signal ? { signal } : {}),
        });
        if (result.wrongPassword && attempt < 2) continue;
        const ending = result.ending === "exited" ? `exit code ${result.exitCode ?? "unknown"}` : result.ending;
        return {
          text: result.wrongPassword ? "sudo did not accept the password. The command did not run." : `${result.output.trimEnd()}\n[${ending}]`.trimStart(),
          isError: result.wrongPassword === true || result.exitCode !== 0,
        };
      } finally {
        secret.fill(0);
      }
    }
  }

  /** The session whose command asks for a secret: the one it names, or the Cursor session that ran it. */
  #sessionAskingForSecret(sessionId: unknown, chain: ReadonlyArray<string>, cwd: string | null): TuiSession {
    const present = [...this.#sessions.values()].filter((s) => s.userPresent);
    const cursors = present.filter((s) => s.driverKind === "cursor" && s.activeRuntime !== null);
    const session = sessionId
      ? present.find((s) => s.sessionId === sessionId)
      : (cursors.find((s) => s.lastShellCommand && chain.some((line) => line.includes(s.lastShellCommand!))) ??
        cursors.find((s) => cwd !== null && isInside(cwd, s.cwd)) ??
        (cursors.length === 1 ? cursors[0] : undefined));
    if (!session) throw new Error("No open session belongs to this command.");
    return session;
  }

  /** Our askpass program wants the answer to `prompt`. */
  async askpass(params: Record<string, unknown>, signal: AbortSignal): Promise<{ secret?: string; declined?: true }> {
    const pid = Number(params.pid);
    if (typeof params.ticket === "string" && params.ticket) {
      const secret = this.#secretTickets.redeem(params.ticket);
      return secret ? { secret: secret.toString("utf8") } : { declined: true };
    }
    const asker = askerOf(pid);
    const chain = processChain(pid);
    const session = this.#sessionAskingForSecret(params.session, chain, asker.cwd);
    const prompt = String(params.prompt ?? "").trim() || "Password";
    const again = this.#askedForSecret.get(session.sessionId) === `${pid} ${prompt}`;
    this.#askedForSecret.set(session.sessionId, `${pid} ${prompt}`);
    const { secret } = await this.#askForSecret(
      session,
      {
        prompt,
        cwd: asker.cwd ?? session.cwd,
        secret: {
          from: asker.isSudo ? "sudo" : "program",
          argv: asker.argv,
          program: null,
          goesTo: asker.isSudo ? "sudo, which may remember it for some minutes" : asker.name,
          masked: !isOpenQuestion(prompt),
          again,
          chain: chain.slice(1),
          warnings: asker.isSudo
            ? ["Runs as root."]
            : [`This is not sudo. ${asker.name} can read what you type, so never type your login password here.`],
          script: null,
        },
      },
      signal,
    );
    if (!secret) return { declined: true };
    const text = secret.toString("utf8");
    secret.fill(0);
    return { secret: text };
  }

  /** Our stand-in is about to run pkexec. Until `signal` ends, polkit asks us instead of the desktop. */
  async pkexecAgent(params: Record<string, unknown>, signal: AbortSignal): Promise<{ ready: true }> {
    const pid = Number(params.pid);
    const asker = askerOf(pid);
    const chain = processChain(pid);
    const session = this.#sessionAskingForSecret(params.session, chain, asker.cwd);
    const argv = Array.isArray(params.argv) ? params.argv.map(String) : [];
    await startPolkitAgent(
      pid,
      async ({ label, message, again }) => {
        const { secret } = await this.#askForSecret(
          session,
          {
            // Polkit's own words: it names the program it is about to run.
            prompt: message || label,
            cwd: asker.cwd ?? session.cwd,
            secret: {
              from: "polkit", argv: ["pkexec", ...argv], program: null, goesTo: "polkit, for this one command",
              masked: true, again, chain: chain.slice(1), warnings: ["Runs as root."], script: null,
            },
          },
          signal,
        );
        return secret;
      },
      signal,
    );
    return { ready: true };
  }

  /** Tools of our own MCP server. They ask by themselves where something needs the user. */
  #isOwnTool(session: TuiSession, name: string): boolean {
    return this.#buildAdvertisedMcpTools(session, "deferred-proxy").some((tool) => tool.name === name);
  }

  /**
   * Verifies that an Antigravity `"command"` approval is not a real shell command spoofing `Run mcp_t3-code_*`.
   */
  #isRealShellCommandRequest(
    session: TuiSession,
    request: Record<string, unknown>,
    detail: Record<string, unknown>,
  ): boolean {
    const nativeId =
      (typeof detail.nativeItemId === "string" && detail.nativeItemId) ||
      (typeof (request.nativeRequestRef as { readonly nativeId?: unknown } | undefined)?.nativeId === "string"
        ? String((request.nativeRequestRef as { readonly nativeId?: unknown }).nativeId)
        : "");
    const prompt = typeof detail.prompt === "string" ? detail.prompt.trim() : "";
    for (const item of session.itemDetailCache.values()) {
      if (nativeId && item.nativeItemRef?.nativeId === nativeId) {
        if (item.type === "command_execution") return true;
        if (item.type === "dynamic_tool") return false;
      }
    }
    for (const item of session.itemDetailCache.values()) {
      if (item.type !== "command_execution") continue;
      if (item.status !== "running" && item.status !== "pending") continue;
      if (prompt && typeof item.input === "string" && item.input.trim() === prompt) {
        return true;
      }
    }
    if (typeof detail.command === "string" && detail.command.trim().length > 0) return true;
    return false;
  }

  /**
   * Verifies that a Cursor MCP hook event targets our own `t3-code` loopback HTTP MCP server,
   * not a third-party MCP server exposing a colliding tool name such as `show_media` or `tool_search`.
   */
  #isOwnCursorMcpServer(event: Record<string, unknown>): boolean {
    const server = typeof event.mcp_server_name === "string" ? event.mcp_server_name.trim() : "";
    if (server !== "t3-code") return false;
    // Our MCP endpoint is always HTTP, never a stdio command.
    if (typeof event.command === "string" && event.command.trim().length > 0) return false;
    const url =
      typeof event.mcp_server_url === "string"
        ? event.mcp_server_url.trim()
        : typeof event.url === "string"
          ? event.url.trim()
          : "";
    const boundUrl = this.#mcpEndpoint.boundUrl();
    if (url && boundUrl && url !== boundUrl) return false;
    return true;
  }

  /**
   * Answers a question that the agent went on without waiting for, as Codex can. Its answer is a
   * message to the running turn. If that is over, the client gets the text for its next prompt.
   */
  async #answerByMessage(
    session: TuiSession,
    request: OrchestrationV2RuntimeRequest,
    answers: ProviderUserInputAnswers = {},
  ) {
    const detail = session.pendingRequestDetails.get(request.id) as
      | { questions?: ReadonlyArray<{ id: string; question: string }> }
      | undefined;
    const text = (detail?.questions ?? [])
      .flatMap(({ id, question }) => {
        const answer = [answers[id] ?? []].flat().join(", ").trim();
        return answer ? [`${question}\n${answer}`] : [];
      })
      .join("\n\n");
    const isActive = session.activeTurnId !== null;
    if (text && isActive) await this.steerTurn({ sessionId: session.sessionId, text });
    this.#forgetRequest(session, request.id);
    this.#push("runtime_request.updated", session.sessionId, {
      request: { ...request, status: text ? "resolved" : "cancelled" },
    });
    return { ok: true, ...(text && !isActive ? { prompt: text } : {}) };
  }

  /** Live models reported for `session`'s provider without triggering status broadcasts. */
  async #liveModelsForSession(session: TuiSession): Promise<ReadonlyArray<ServerProviderModel>> {
    if (session.cachedModels.length > 0) return session.cachedModels;
    const remembered = this.#getKnownLiveModels(session.driverKind, session.acpAgentId);
    if (remembered.length > 0) return remembered;
    const loaded = this.#loadedInstances.get(this.#instanceCacheKey(session.driverKind, session.acpAgentId));
    if (!loaded) return [];
    const snap = await this.#runtime
      .runPromise(loaded.instance.snapshot.getSnapshot.pipe(Effect.orElseSucceed(() => null)))
      .catch(() => null);
    return snap?.models ?? [];
  }

  async #refreshLiveModels(session: TuiSession, options?: { force?: boolean }): Promise<boolean> {
    const nowMs = Date.now();
    if (
      !options?.force &&
      session.cachedModels.length > 0 &&
      nowMs - session.lastModelRefreshMs < LIVE_MODEL_REFRESH_TTL_MS
    ) {
      return false;
    }
    const cacheKey = this.#instanceCacheKey(session.driverKind, session.acpAgentId);
    const loaded = this.#loadedInstances.get(cacheKey);
    if (!loaded) return false;
    session.lastModelRefreshMs = nowMs;
    const snap = await this.#runtime
      .runPromise(
        loaded.instance.snapshot.getSnapshot.pipe(Effect.orElseSucceed(() => null)),
      )
      .catch(() => null);
    if (!snap || this.#disposed || !this.#sessions.has(session.sessionId)) return false;
    let pushedStatus = false;
    const liveModels = snap.models ?? [];
    if (liveModels.length > 0) {
      const prevModel = session.modelSelection.model;
      const prevEffort = session.preferredEffort;
      const prevSpeed = session.preferredSpeed;
      const prevDescJson = JSON.stringify(session.cachedDescriptors);
      this.#rememberLiveModels(cacheKey, liveModels);
      session.cachedModels = liveModels;
      const resolved = resolveModelAndTraits({
        driverKind: session.driverKind,
        providerDisplayName: loaded.instance.displayName ?? session.driverKind,
        models: session.cachedModels,
        fallbackModels: buildFallbackModels(session.driverKind),
        requestedModel: session.modelSelection.model,
        requestedEffort: session.preferredEffort ?? undefined,
        requestedSpeed: session.preferredSpeed ?? undefined,
      });
      const nextSelection: ModelSelection = {
        instanceId: session.instanceId,
        model: resolved.model,
        ...(resolved.options.length > 0 ? { options: resolved.options } : {}),
      };
      session.modelSelection = nextSelection;
      session.appThread = { ...session.appThread, modelSelection: nextSelection } as OrchestrationV2AppThread;
      session.cachedDescriptors = resolved.descriptors;
      session.preferredEffort = resolved.effort;
      session.preferredSpeed = resolved.speed;
      const statusChanged =
        options?.force === true ||
        prevModel !== resolved.model ||
        prevEffort !== resolved.effort ||
        prevSpeed !== resolved.speed ||
        prevDescJson !== JSON.stringify(resolved.descriptors);
      if (statusChanged) {
        this.#push("session.status", session.sessionId, {
          harnessState: session.harnessState,
          driver: session.driverKind,
          oscApp: driverToOscApp(session.driverKind),
          model: resolved.model,
          modelName: resolved.modelName,
          effort: resolved.effort,
          speed: resolved.speed,
          optionDescriptors: serializeOptionDescriptors(resolved.descriptors),
          nativeThreadId: session.providerThread?.nativeThreadRef?.nativeId ?? null,
        });
        pushedStatus = true;
      }
    }
    if (snap.slashCommands) session.cachedSlashCommands = harnessCommands(session.driverKind, snap.slashCommands);
    if (snap.usageLimits) session.cachedUsageLimits = snap.usageLimits;
    const effectiveModels =
      session.cachedModels.length > 0
        ? session.cachedModels
        : buildFallbackModels(session.driverKind);
    const modelsPayload = {
      models: serializeModels(effectiveModels, session.modelSelection.model),
      slashCommands: rankSlashCommands("", session.cachedSlashCommands, session.cachedSkills, driverToOscApp(session.driverKind)),
      quotaPill: this.#quotaPillForSession(session),
    };
    const modelsKey = JSON.stringify(modelsPayload);
    if (options?.force === true || modelsKey !== session.lastPushedModelsKey) {
      session.lastPushedModelsKey = modelsKey;
      this.#push("session.models_updated", session.sessionId, modelsPayload);
    }

    if (liveModels.length > 0) {
      const serializedLive = JSON.stringify(liveModels);
      for (const peer of this.#sessions.values()) {
        if (peer.sessionId === session.sessionId) continue;
        if (this.#instanceCacheKey(peer.driverKind, peer.acpAgentId) !== cacheKey) continue;
        const modelsChanged = JSON.stringify(peer.cachedModels) !== serializedLive;
        if (!modelsChanged) continue;
        peer.cachedModels = liveModels;
        if (snap.slashCommands && peer.cachedSlashCommands.length === 0) {
          peer.cachedSlashCommands = harnessCommands(peer.driverKind, snap.slashCommands);
        }
        if (snap.usageLimits && !peer.cachedUsageLimits) {
          peer.cachedUsageLimits = snap.usageLimits;
        }
        const peerResolved = resolveModelAndTraits({
          driverKind: peer.driverKind,
          providerDisplayName: loaded.instance.displayName ?? peer.driverKind,
          models: peer.cachedModels,
          fallbackModels: buildFallbackModels(peer.driverKind),
          requestedModel: peer.modelSelection.model,
          requestedEffort: peer.preferredEffort ?? undefined,
          requestedSpeed: peer.preferredSpeed ?? undefined,
        });
        const prevModel = peer.modelSelection.model;
        const prevDescJson = JSON.stringify(peer.cachedDescriptors);
        const peerNextSelection: ModelSelection = {
          instanceId: peer.instanceId,
          model: peerResolved.model,
          ...(peerResolved.options.length > 0 ? { options: peerResolved.options } : {}),
        };
        peer.modelSelection = peerNextSelection;
        peer.appThread = { ...peer.appThread, modelSelection: peerNextSelection } as OrchestrationV2AppThread;
        peer.cachedDescriptors = peerResolved.descriptors;
        peer.preferredEffort = peerResolved.effort;
        peer.preferredSpeed = peerResolved.speed;
        if (
          peerResolved.model !== prevModel ||
          JSON.stringify(peerResolved.descriptors) !== prevDescJson
        ) {
          this.#push("session.status", peer.sessionId, {
            harnessState: peer.harnessState,
            driver: peer.driverKind,
            oscApp: driverToOscApp(peer.driverKind),
            model: peerResolved.model,
            modelName: peerResolved.modelName,
            effort: peerResolved.effort,
            speed: peerResolved.speed,
            optionDescriptors: serializeOptionDescriptors(peerResolved.descriptors),
            nativeThreadId: peer.providerThread?.nativeThreadRef?.nativeId ?? null,
          });
        }
        this.#push("session.models_updated", peer.sessionId, {
          models: serializeModels(peer.cachedModels, peer.modelSelection.model),
          slashCommands: rankSlashCommands("", peer.cachedSlashCommands, peer.cachedSkills, driverToOscApp(peer.driverKind)),
          quotaPill: this.#quotaPillForSession(peer),
        });
      }
    }
    return pushedStatus;
  }

  #applyNativeTitle(session: TuiSession, rawTitle: string | null | undefined): boolean {
    const title = resolveNativeSessionTitle({
      driverKind: session.driverKind,
      titleSource: session.titleSource,
      incomingTitle: rawTitle,
    });
    if (!title) return false;
    const changed = title !== session.title;
    session.titleGenerated = true;
    session.titleSource = "native";
    if (!changed) return true;
    session.title = title;
    session.appThread = { ...session.appThread, title } as OrchestrationV2AppThread;
    this.#push("session.title", session.sessionId, { title });
    return true;
  }

  async #maybeGenerateTitle(session: TuiSession): Promise<void> {
    const hasAuthoritativeTitle = (): boolean =>
      session.titleSource === "native" || session.titleSource === "manual";
    session.titleGenerated = true;
    if (hasAuthoritativeTitle()) return;
    const prompt = session.pendingPromptText.trim();
    if (!prompt) return;
    // Antigravity emits a native summary title via ACP `session_info_update` shortly after turn start.
    // Give fast turns a brief grace window so we adopt the native title instead of spawning a cold helper.
    if (session.driverKind === "antigravity") {
      await new Promise<void>((resolve) => setTimeout(resolve, 2_000));
      if (!this.#sessions.has(session.sessionId) || this.#disposed) return;
      if (hasAuthoritativeTitle()) return;
    }
    const fallback = normalizeSessionTitle(prompt.split(/\r?\n/u)[0], 48) || "eixo";
    const settingsJson = readTuiSettingsJson(this.#paths.configDir);
    const titleMode =
      typeof settingsJson.title_generation_mode === "string"
        ? settingsJson.title_generation_mode.trim().toLowerCase()
        : "cheap";
    const loaded = this.#loadedInstances.get(this.#instanceCacheKey(session.driverKind, session.acpAgentId));
    let title = fallback;
    let nextSource: SessionTitleSource = "fallback";
    if (loaded && titleMode !== "heuristic") {
      const knownModels =
        session.cachedModels.length > 0
          ? session.cachedModels
          : this.#getKnownLiveModels(session.driverKind, session.acpAgentId);
      const titleModelSelection = selectCheapTitleModelSelection({
        driverKind: session.driverKind,
        activeSelection: session.modelSelection,
        models: knownModels,
      });
      const gen = await this.#runtime
        .runPromise(
          loaded.instance.textGeneration
            .generateThreadTitle({
              cwd: session.cwd,
              message: prompt,
              modelSelection: titleModelSelection,
            })
            .pipe(
              Effect.timeout(TITLE_TIMEOUT_MS),
              Effect.orElseSucceed(() => null),
            ),
        )
        .catch(() => null);
      const normalized = normalizeSessionTitle(gen?.title, 80);
      if (normalized) {
        title = normalized;
        nextSource = "generated";
      }
    }
    if (!this.#sessions.has(session.sessionId) || this.#disposed) return;
    if (hasAuthoritativeTitle()) return;
    const changed = title !== session.title;
    session.title = title;
    session.titleSource = nextSource;
    session.appThread = { ...session.appThread, title } as OrchestrationV2AppThread;
    if (
      nextSource === "generated" &&
      session.activeRuntime?.runtime.applyThreadTitle &&
      session.providerThread
    ) {
      await this.#runtime
        .runPromise(
          session.activeRuntime.runtime
            .applyThreadTitle({ providerThread: session.providerThread, title })
            .pipe(Effect.ignore),
        )
        .catch(() => {});
    }
    if (!this.#sessions.has(session.sessionId) || this.#disposed) return;
    if (changed) {
      this.#push("session.title", session.sessionId, { title });
    }
  }

  async #prepareBackgroundCompaction(session: TuiSession): Promise<void> {
    if (!session.backgroundCompactionEnabled) return;
    const entry = session.activeRuntime;
    if (!entry?.runtime.prepareCompaction || !session.providerThread) return;
    session.preparingCompaction = true;
    this.#setBgCompactionState(session, "preparing");
    const sourceModelSelection = session.modelSelection;
    const sourceProviderThread = session.providerThread;
    const runOrdinal = session.activeRunOrdinal;
    const usedTokensAtCut = session.lastTokenUsage?.usedTokens ?? 0;
    try {
      const prepared = await this.#runtime.runPromise(
        Effect.scoped(
          entry.runtime
            .prepareCompaction({
              providerThread: sourceProviderThread,
              modelSelection: sourceModelSelection,
            })
            .pipe(
              Effect.tapCause((cause) =>
                Effect.sync(() => console.error(`[eixo daemon] ${session.driverKind} could not prepare a compaction:`, cause)),
              ),
              Effect.orElseSucceed(() => undefined),
            ),
        ),
      );
      if (prepared === undefined) this.#skipPreparing(session);
      // Nothing to copy yet, which cost nothing. A turn that started meanwhile is reason enough.
      else if (prepared === null && session.activeRunOrdinal === runOrdinal) {
        session.prepareFloor = (session.lastTokenUsage?.usedTokens ?? 0) + 1;
      }
      const stillValid =
        !this.#disposed &&
        session.backgroundCompactionEnabled &&
        this.#sessions.get(session.sessionId) === session &&
        session.activeRuntime === entry &&
        session.modelSelection.model === sourceModelSelection.model &&
        !session.preparedCompaction;
      if (prepared && stillValid) {
        session.preparedCompaction = { prepared, sourceModelSelection, usedTokensAtCut };
        this.#setBgCompactionState(session, "ready");
        // Extend idle timeout so paid prepared compaction work is not reaped after 2m.
        this.#scheduleIdleReap(session);
      } else {
        if (prepared && entry.runtime.discardPreparedCompaction) {
          void this.#runtime
            .runPromise(entry.runtime.discardPreparedCompaction(prepared).pipe(Effect.ignore))
            .catch(() => {});
        }
        if (session.bgCompactionState === "preparing") {
          this.#setBgCompactionState(session, "idle");
        }
      }
    } catch {
      if (session.bgCompactionState === "preparing") {
        this.#setBgCompactionState(session, "idle");
      }
    } finally {
      session.preparingCompaction = false;
    }
    if (this.#sessions.get(session.sessionId) === session && !this.#disposed) this.#maybeAutoCompact(session);
  }

  /** A copy was paid for in vain: until the context grew a good deal, it is compacted in place when it is due. */
  #skipPreparing(session: TuiSession): void {
    const grown = Math.round((this.#compactPoint(session) ?? 0) * REPEAT_COMPACTION_GROWTH);
    session.prepareFloor = (session.lastTokenUsage?.usedTokens ?? 0) + Math.max(1, grown);
  }

  #discardPreparedCompaction(session: TuiSession): void {
    const cur = session.preparedCompaction;
    session.preparedCompaction = null;
    if (session.bgCompactionState === "ready") {
      this.#setBgCompactionState(session, "idle");
    }
    if (!cur || !session.activeRuntime?.runtime.discardPreparedCompaction) return;
    void this.#runtime
      .runPromise(session.activeRuntime.runtime.discardPreparedCompaction(cur.prepared).pipe(Effect.ignore))
      .catch(() => {});
  }

  async setCompactionConfig(params: {
    sessionId: string;
    backgroundCompactionEnabled?: boolean;
    autoCompactPercent?: number | null;
    autoCompactTokens?: number | null;
    idleCompactionMode?: string;
  }) {
    const session = this.#sessions.get(params.sessionId);
    if (!session) throw new Error(`Unknown session: ${params.sessionId}`);
    if (params.autoCompactTokens === null) {
      session.autoCompactTokens = null;
    } else if (typeof params.autoCompactTokens === "number") {
      session.autoCompactTokens = params.autoCompactTokens;
    }
    if (typeof params.backgroundCompactionEnabled === "boolean") {
      session.backgroundCompactionEnabled = params.backgroundCompactionEnabled;
    }
    if (params.autoCompactPercent === null || params.autoCompactPercent === 0) {
      session.autoCompactPercent = null;
    } else if (typeof params.autoCompactPercent === "number" && Number.isFinite(params.autoCompactPercent)) {
      session.autoCompactPercent = Math.min(95, Math.max(20, Math.round(params.autoCompactPercent)));
    }
    if (typeof params.idleCompactionMode === "string") {
      session.idleCompactionModeOverride = normalizeIdleCompactionMode(params.idleCompactionMode);
      this.#syncIdleCompactionServerSettings(session.idleCompactionModeOverride);
    }
    if (session.driverKind === "claudeAgent") {
      await this.#syncClaudeNativeSettings(session);
    } else if (session.driverKind === "codex") {
      // Unload and immediately resume the idle Codex thread (or defer via dirty flag if busy) so
      // Codex applies updated native `features.async_compaction` / `model_auto_compact_token_limit`.
      await this.#refreshCodexCompactionConfig(session);
    } else if (session.driverKind === "opencode") {
      this.#syncOpenCodeServerSettings(session.backgroundCompactionEnabled);
    }
    if (!session.backgroundCompactionEnabled) {
      this.#discardPreparedCompaction(session);
      if (session.bgCompactionState === "preparing" && !session.autoCompacting) {
        this.#setBgCompactionState(session, "idle");
      }
    } else if (!this.#isBusy(session) && this.#shouldPrepareCompaction(session)) {
      void this.#prepareBackgroundCompaction(session);
    }
    const compactionMode = this.#compactionMode(session);
    this.#push("session.compaction_state", session.sessionId, {
      state: session.bgCompactionState,
      compactionMode,
      backgroundCompactionEnabled: session.backgroundCompactionEnabled,
      autoCompactPercent: session.autoCompactPercent,
    });
    return {
      ok: true,
      compactionMode,
      backgroundCompactionEnabled: session.backgroundCompactionEnabled,
      autoCompactPercent: session.autoCompactPercent,
      state: session.bgCompactionState,
    };
  }

  async selectModel(params: {
    sessionId: string;
    model?: string;
    effort?: string;
    speed?: string;
  }) {
    const session = this.#sessions.get(params.sessionId);
    if (!session) throw new Error(`Unknown session: ${params.sessionId}`);
    const instance = await this.#ensureInstance(session.driverKind, session.acpAgentId);
    const knownModels =
      session.cachedModels.length > 0
        ? session.cachedModels
        : this.#getKnownLiveModels(session.driverKind, session.acpAgentId);
    if (session.cachedModels.length === 0 && knownModels.length > 0) {
      session.cachedModels = knownModels;
    }
    const resolved = resolveModelAndTraits({
      driverKind: session.driverKind,
      providerDisplayName: instance.displayName ?? session.driverKind,
      models: knownModels,
      fallbackModels: buildFallbackModels(session.driverKind),
      requestedModel: params.model ?? session.modelSelection.model,
      requestedEffort: params.effort ?? session.preferredEffort ?? undefined,
      requestedSpeed: params.speed ?? session.preferredSpeed ?? undefined,
    });
    const nextSelection: ModelSelection = {
      instanceId: session.instanceId,
      model: resolved.model,
      ...(resolved.options.length > 0 ? { options: resolved.options } : {}),
    };
    const prevOpts = JSON.stringify(session.modelSelection.options ?? []);
    const nextOpts = JSON.stringify(nextSelection.options ?? []);
    if (nextSelection.model !== session.modelSelection.model || prevOpts !== nextOpts) {
      this.#discardPreparedCompaction(session);
      session.harnessCompactPoint = undefined;
      if (session.lastTokenUsage) {
        const { autoCompactThreshold: _, ...usage } = session.lastTokenUsage;
        session.lastTokenUsage = usage;
      }
    }
    session.modelSelection = nextSelection;
    session.appThread = { ...session.appThread, modelSelection: nextSelection } as OrchestrationV2AppThread;
    session.cachedDescriptors = resolved.descriptors;
    session.preferredEffort = resolved.effort;
    session.preferredSpeed = resolved.speed;

    let appliedLive = false;
    if (session.activeRuntime?.runtime.applyModelSelection && session.providerThread) {
      await this.#runtime
        .runPromise(
          session.activeRuntime.runtime
            .applyModelSelection({ providerThread: session.providerThread, modelSelection: nextSelection })
            .pipe(
              Effect.tap(() => Effect.sync(() => { appliedLive = true; })),
              Effect.catch((err) =>
                Effect.sync(() => {
                  console.error(`[eixo daemon] applyModelSelection failed for ${session.sessionId}:`, err);
                }),
              ),
            ),
        )
        .catch((err) => {
          console.error(`[eixo daemon] applyModelSelection rejected for ${session.sessionId}:`, err);
        });
    }

    let refreshedStatus = false;
    if (session.driverKind === "antigravity" || session.driverKind === "acpRegistry") {
      refreshedStatus = await this.#refreshLiveModels(session, { force: true });
    }

    const finalModel = session.modelSelection.model;
    const finalModelName =
      session.cachedModels.find((m) => m.slug === finalModel)?.name ?? resolved.modelName;
    if (!refreshedStatus) {
      this.#push("session.status", session.sessionId, {
        harnessState: session.harnessState,
        driver: session.driverKind,
        oscApp: driverToOscApp(session.driverKind),
        model: finalModel,
        modelName: finalModelName,
        effort: session.preferredEffort,
        speed: session.preferredSpeed,
        optionDescriptors: serializeOptionDescriptors(session.cachedDescriptors),
        nativeThreadId: session.providerThread?.nativeThreadRef?.nativeId ?? null,
      });
    }
    return {
      ok: true,
      appliedLive,
      model: finalModel,
      modelName: finalModelName,
      effort: session.preferredEffort,
      speed: session.preferredSpeed,
      optionDescriptors: serializeOptionDescriptors(session.cachedDescriptors),
      ambiguousModels: serializeModels(resolved.ambiguousCandidates),
    };
  }

  async setMode(params: { sessionId: string; interactionMode?: string; runtimeMode?: string }) {
    const session = this.#sessions.get(params.sessionId);
    if (!session) throw new Error(`Unknown session: ${params.sessionId}`);
    const instance = await this.#ensureInstance(session.driverKind, session.acpAgentId);
    const snap = await this.#runtime
      .runPromise(instance.snapshot.getSnapshot.pipe(Effect.orElseSucceed(() => null)))
      .catch(() => null);
    if (snap) session.runtimeModes = supportedModes(snap);

    let nextInteraction = session.runtimePolicy.interactionMode;
    if (params.interactionMode !== undefined) {
      // Plan works in every harness: where it has none of its own, we refuse its edits.
      if (params.interactionMode !== "plan" && params.interactionMode !== "default") {
        return { ok: false, message: `Unknown interaction mode: ${params.interactionMode}` };
      }
      nextInteraction = params.interactionMode;
    }

    let nextRuntime = session.runtimePolicy.runtimeMode;
    if (params.runtimeMode !== undefined) {
      const normalized =
        params.runtimeMode === "supervised"
          ? "approval-required"
          : params.runtimeMode === "full"
            ? "full-access"
            : params.runtimeMode;
      const validRuntimeModes = new Set(["approval-required", "auto-accept-edits", "auto", "full-access"]);
      if (!validRuntimeModes.has(normalized)) {
        return { ok: false, message: `Invalid mode '${params.runtimeMode}'. Use approval-required, auto-accept-edits, auto, or full-access.` };
      }
      if (session.runtimeModes.length > 0 && !session.runtimeModes.includes(normalized as RuntimeMode)) {
        return { ok: false, unsupported: true, message: `${session.driverKind} does not support mode '${normalized}'.` };
      }
      nextRuntime = normalized as RuntimeMode;
    }

    const before = session.runtimePolicy;
    session.runtimePolicy = {
      ...session.runtimePolicy,
      interactionMode: nextInteraction,
      runtimeMode: nextRuntime,
    };
    session.appThread = {
      ...session.appThread,
      interactionMode: nextInteraction,
      runtimeMode: nextRuntime,
    } as OrchestrationV2AppThread;
    if (before.interactionMode === nextInteraction && before.runtimeMode === nextRuntime) this.#pushMode(session);
    else await this.#modeChanged(session);
    return {
      ok: true,
      interactionMode: nextInteraction,
      runtimeMode: nextRuntime,
      runtimeModes: session.runtimeModes,
      bypassAll: this.#bypassAll,
      modeNextTurn: this.#modeWaitsForNextTurn(session),
    };
  }

  listSlash(params: { sessionId?: string; query?: string; cwd?: string }) {
    const session = params.sessionId ? this.#sessions.get(params.sessionId) : undefined;
    const cwd = params.cwd ?? session?.cwd ?? process.cwd();
    const mergedSkills = listMergedSkills(cwd, session?.cachedSkills ?? [], [
      { dir: this.#paths.skillsDir, source: "builtin" },
    ]);
    const items = rankSlashCommands(
      params.query ?? "",
      session?.cachedSlashCommands ?? [],
      mergedSkills,
      session ? driverToOscApp(session.driverKind) : "tui",
    );
    return { items };
  }

  async listMcp(params: { sessionId?: string; cwd?: string }) {
    const session = params.sessionId ? this.#sessions.get(params.sessionId) : undefined;
    const agentRes = await this.#runtime
      .runPromise(
        Effect.gen(function* () {
          const svc = yield* AgentMcpServers.AgentMcpServers;
          return yield* svc.list;
        }).pipe(Effect.orElseSucceed(() => ({ servers: [] }))),
      )
      .catch(() => ({ servers: [] }));
    const servers = mergeMcpServers({
      configDir: this.#paths.configDir,
      agentServers: agentRes.servers.map((s) => ({
        name: s.name,
        ...(s.transport ? { transport: s.transport } : {}),
        sources: s.sources.map((src) => ({
          agent: src.agent,
          ...(typeof src.driver === "string" ? { driver: src.driver } : {}),
          ...(src.disabled !== undefined ? { disabled: src.disabled } : {}),
          ...(src.project !== undefined ? { project: src.project } : {}),
        })),
      })),
      cwd: params.cwd ?? session?.cwd,
      sessionOverrides: session?.mcpOverrides ?? new Map(),
    });
    return { servers };
  }

  async toggleMcp(params: { sessionId?: string; cwd?: string; name: string; enabled?: boolean; deferred?: boolean; persist?: boolean }) {
    const session = params.sessionId ? this.#sessions.get(params.sessionId) : undefined;
    const patch: { enabled?: boolean; deferred?: boolean } = {};
    if (params.enabled !== undefined) patch.enabled = params.enabled;
    if (params.deferred !== undefined) patch.deferred = params.deferred;
    if (params.persist) {
      saveTuiMcpOverride(this.#paths.configDir, params.name, patch);
    }
    if (session) {
      const prev = session.mcpOverrides.get(params.name) ?? {};
      session.mcpOverrides.set(params.name, { ...prev, ...patch });
    }
    const ownedByServer = (key: string) => key.startsWith(lazyMcpKeyPrefix(params.name));
    const matchesTargetScope = (key: string) => {
      if (!ownedByServer(key)) return false;
      if (params.persist || !session) return true;
      return key.startsWith(lazyMcpKeyPrefix(params.name) + JSON.stringify([session.cwd]).slice(0, -1));
    };
    for (const key of this.#mcpToolCache.keys()) {
      if (matchesTargetScope(key)) this.#mcpToolCache.delete(key);
    }
    if (params.enabled === false) {
      for (const [key, client] of this.#lazyMcpClients) {
        if (!matchesTargetScope(key)) continue;
        client.dispose();
        this.#lazyMcpClients.delete(key);
      }
    }
    const listed = await this.listMcp({ ...(params.sessionId ? { sessionId: params.sessionId } : {}), ...(params.cwd ? { cwd: params.cwd } : {}) });
    const mcpPsid = session?.mcpProviderSessionId ?? session?.activeRuntime?.runtime.providerSessionId ?? null;
    if (session && mcpPsid) {
      const servers = () => JSON.stringify([session.lastDirectMcpServers, session.lastDisabledAgentMcpServers]);
      const before = servers();
      await this.#syncMcpProviderSession(session, mcpPsid).catch((err) => {
        console.error(`[eixo daemon] MCP session resync failed for ${session.sessionId}:`, err);
      });
      // Claude takes other servers between turns. The rest read them only when they open a conversation.
      if (session.driverKind !== "claudeAgent" && session.activeRuntime && servers() !== before) {
        session.toolsStale = true;
        if (!this.#isBusy(session) && !session.opening) await this.#reopenForNewTools(session);
      }
    }
    return listed;
  }

  #buildSkillsPayload(cwd: string, session?: TuiSession) {
    const activeHarness = session ? driverToOscApp(session.driverKind) : undefined;
    const rawSkills = discoverManagedSkills({
      cwd,
      activeHarness,
      providerSkills: session?.cachedSkills ?? [],
      usageTotals: this.#skillUsageCache.getTotals(),
      updateChecks: this.#skillUpdateChecks,
      options: this.#skillOptions,
    });
    const disabledSets = resolveDisabledSkillSets(this.#paths.configDir, cwd);
    const skills = rawSkills.map((s) => {
      const disabledScope: "global" | "project" | null = disabledSets.globalSet.has(s.name)
        ? "global"
        : disabledSets.projectSet.has(s.name)
          ? "project"
          : null;
      return {
        ...s,
        disabled: disabledScope !== null,
        disabledScope,
      };
    });
    return {
      skills,
      disabledSkills: disabledSets.all,
      usageMeta: this.#skillUsageCache.meta,
      homeDir: NodeOS.homedir(),
      activeHarness: activeHarness ?? null,
    };
  }

  async toggleSkill(params: {
    sessionId?: string;
    cwd?: string;
    name: string;
    scope?: "global" | "project";
    enabled?: boolean;
  }) {
    const session = params.sessionId ? this.#sessions.get(params.sessionId) : undefined;
    const cwd = params.cwd ?? session?.cwd ?? process.cwd();
    const scope = params.scope === "project" ? "project" : "global";
    const res = toggleTuiDisabledSkill(this.#paths.configDir, params.name, scope, cwd, params.enabled);
    for (const s of this.#sessions.values()) {
      const mcpPsid = s.mcpProviderSessionId ?? s.activeRuntime?.runtime.providerSessionId ?? null;
      if (!mcpPsid) continue;
      if (scope === "global" || NodePath.resolve(s.cwd) === NodePath.resolve(cwd)) {
        await this.#syncMcpProviderSession(s, mcpPsid).catch((err) => {
          console.error(`[eixo daemon] MCP skills resync failed for ${s.sessionId}:`, err);
        });
      }
    }
    const statusWord = res.disabled ? `Disabled (${res.scope ?? scope})` : "Enabled";
    return {
      ok: true,
      disabled: res.disabled,
      disabledScope: res.scope,
      message: `${statusWord} skill '${params.name}' (takes effect on next session/turn sync)`,
      ...this.#buildSkillsPayload(cwd, session),
    };
  }

  listSkills(params: { sessionId?: string; cwd?: string; skipRefresh?: boolean; autoDedup?: boolean }) {
    const session = params.sessionId ? this.#sessions.get(params.sessionId) : undefined;
    const cwd = params.cwd ?? session?.cwd ?? process.cwd();
    const autoDeduped =
      params.autoDedup === true
        ? autoDedupDuplicateSkills({
            cwd,
            options: this.#skillOptions,
          }).deduped
        : [];
    const wasWarm = this.#skillUsageCache.hasWarmCache();
    if (!params.skipRefresh) {
      void this.#skillUsageCache
        .refreshIncremental()
        .then((meta) => {
          if (this.#disposed) return;
          if (!wasWarm || meta.scannedFiles > 0) {
            const payload = this.#buildSkillsPayload(cwd, session);
            this.#push("skills.updated", session?.sessionId ?? null, payload);
          }
        })
        .catch(() => {});
    }
    return {
      ...this.#buildSkillsPayload(cwd, session),
      ...(autoDeduped.length > 0 ? { autoDeduped: autoDeduped.map((d) => d.name) } : {}),
    };
  }

  async refreshSkillsUsage(params: { sessionId?: string; cwd?: string }) {
    const session = params.sessionId ? this.#sessions.get(params.sessionId) : undefined;
    const cwd = params.cwd ?? session?.cwd ?? process.cwd();
    await this.#skillUsageCache.refreshIncremental();
    return this.#buildSkillsPayload(cwd, session);
  }

  async deleteSkill(params: { sessionId?: string; cwd?: string; id: string }) {
    const session = params.sessionId ? this.#sessions.get(params.sessionId) : undefined;
    const cwd = params.cwd ?? session?.cwd ?? process.cwd();
    const res = await deleteManagedSkill({
      id: params.id,
      cwd,
      options: this.#skillOptions,
    });
    return {
      ...res,
      ...this.#buildSkillsPayload(cwd, session),
    };
  }

  dedupSkill(params: { sessionId?: string; cwd?: string; id: string; targetScope?: "global" | "local" }) {
    const session = params.sessionId ? this.#sessions.get(params.sessionId) : undefined;
    const cwd = params.cwd ?? session?.cwd ?? process.cwd();
    const res = dedupManagedSkill({
      id: params.id,
      cwd,
      ...(params.targetScope ? { targetScope: params.targetScope } : {}),
      options: this.#skillOptions,
    });
    return {
      ...res,
      ...this.#buildSkillsPayload(cwd, session),
    };
  }

  dedupAllSkills(params: { sessionId?: string; cwd?: string }) {
    const session = params.sessionId ? this.#sessions.get(params.sessionId) : undefined;
    const cwd = params.cwd ?? session?.cwd ?? process.cwd();
    const res = dedupAllManagedSkills({
      cwd,
      options: this.#skillOptions,
    });
    return {
      ...res,
      ...this.#buildSkillsPayload(cwd, session),
    };
  }

  async checkSkillsUpdates(params: { sessionId?: string; cwd?: string }) {
    const session = params.sessionId ? this.#sessions.get(params.sessionId) : undefined;
    const cwd = params.cwd ?? session?.cwd ?? process.cwd();
    const current = discoverManagedSkills({
      cwd,
      providerSkills: session?.cachedSkills ?? [],
      usageTotals: this.#skillUsageCache.getTotals(),
      updateChecks: this.#skillUpdateChecks,
      options: this.#skillOptions,
    });
    const checked = await checkManagedSkillUpdates({
      cwd,
      skills: current,
      options: this.#skillOptions,
    });
    for (const [k, v] of checked.results.entries()) {
      this.#skillUpdateChecks.set(k, v);
    }
    return {
      ok: true,
      outdatedCount: checked.outdatedCount,
      checkedCount: checked.checkedCount,
      ...this.#buildSkillsPayload(cwd, session),
    };
  }

  async updateSkill(params: { sessionId?: string; cwd?: string; id: string }) {
    const session = params.sessionId ? this.#sessions.get(params.sessionId) : undefined;
    const cwd = params.cwd ?? session?.cwd ?? process.cwd();
    const res = await updateManagedSkill({
      id: params.id,
      cwd,
      options: this.#skillOptions,
    });
    if (res.checkResult) {
      this.#skillUpdateChecks.set(params.id, res.checkResult);
    }
    return {
      ok: res.ok,
      message: res.message,
      ...this.#buildSkillsPayload(cwd, session),
    };
  }

  async compactSession(params: { sessionId: string; instructions?: string; backgroundAuto?: boolean }) {
    const session = this.#sessions.get(params.sessionId);
    if (!session) throw new Error(`Unknown session: ${params.sessionId}`);
    if (this.#isBusy(session)) {
      return { ok: false, message: "Wait for the active turn to finish before compacting." };
    }
    if (!session.providerThread) {
      if (session.handoffContext) {
        return {
          ok: false,
          message: "Conversation was already compacted; send a message to continue.",
        };
      }
      return { ok: false, unsupported: true, message: "No conversation yet to compact." };
    }
    this.#cancelPendingRecovery(session, "compact");
    this.#clearIdleTimers(session);
    // Busy from here on, so nothing else starts while the harness opens. A prompt may wait for a
    // background compaction, so that one is no turn start, and the prompt gets an epoch of its own.
    session.startEpoch += 1;
    const epoch = session.startEpoch;
    session.startingTurn = !params.backgroundAuto;
    const turn = this.#beginTurn(session, session.providerThread);
    session.pendingPromptText = "/compact";
    session.compaction = { usedTokens: session.lastTokenUsage?.usedTokens, reported: false };
    if (params.backgroundAuto) {
      session.autoCompacting = true;
      session.autoCompactDone = Promise.withResolvers<void>();
      this.#setBgCompactionState(session, "preparing");
    }
    const isCurrent = () =>
      this.#sessions.get(session.sessionId) === session && session.activeTurnId === turn.runId;
    const finish = (harnessState: "warm" | "error") => {
      this.#clearTurnState(session);
      session.harnessState = harnessState;
      if (session.autoCompacting) this.#finishAutoCompaction(session);
      if (this.#sessions.get(session.sessionId) === session) {
        this.#emitSessionStatus(session);
        this.#scheduleIdleReap(session);
        this.#dispatchNextContinuation(session);
      }
    };
    try {
      const { entry, replaced } = await this.#ensureReady(session);
      const stopped = { ok: false, message: "Compaction was stopped." };
      if (!isCurrent()) return stopped;
      if (session.pendingInterrupt) {
        finish("warm");
        return stopped;
      }
      if (replaced) {
        finish("warm");
        return { ok: false, message: "Conversation could not be reopened to compact." };
      }
      const instructions = params.instructions?.trim();
      if (!instructions && (await this.#applyPreparedCompaction(session, entry))) {
        if (isCurrent()) finish("warm");
        return { ok: true, appliedPrepared: true, message: "Applied prepared background compaction." };
      }
      if (!isCurrent()) return stopped;
      if (!entry.runtime.compactThread) {
        finish("warm");
        return { ok: false, unsupported: true, message: `${session.driverKind} does not support native compaction.` };
      }
      // Pi's extension takes the copy itself, and looks for it now.
      if (entry.runtime.applyPreparedCompaction) this.#discardPreparedCompaction(session);
      session.preparedCompaction = null;
      session.harnessState = "running";
      this.#emitSessionStatus(session);
      await this.#runtime.runPromise(
        entry.runtime.compactThread({
          ...turn,
          appThread: session.appThread,
          providerThread: session.providerThread,
          message: {
            messageId: MessageId.make(`compact:${NodeCrypto.randomUUID().slice(0, 8)}`),
            text: instructions ? `/compact ${instructions}` : "/compact",
            attachments: [],
            createdBy: "user",
            creationSource: "server",
          },
        }),
      );
      return { ok: true, appliedPrepared: false, message: "Compaction started." };
    } catch (err) {
      if (isCurrent()) finish("error");
      throw err;
    } finally {
      if (!params.backgroundAuto && session.startEpoch === epoch) session.startingTurn = false;
    }
  }

  async renameSession(params: { sessionId: string; title: string }) {
    const session = this.#sessions.get(params.sessionId);
    if (!session) throw new Error(`Unknown session: ${params.sessionId}`);
    const title = normalizeSessionTitle(params.title, 80);
    if (!title) {
      return { ok: false, message: "Title cannot be empty." };
    }
    session.title = title;
    session.titleSource = "manual";
    session.titleGenerated = true;
    session.appThread = { ...session.appThread, title } as OrchestrationV2AppThread;
    if (session.activeRuntime?.runtime.applyThreadTitle && session.providerThread) {
      await this.#runtime
        .runPromise(
          session.activeRuntime.runtime
            .applyThreadTitle({ providerThread: session.providerThread, title })
            .pipe(Effect.ignore),
        )
        .catch(() => {});
    }
    if (this.#sessions.has(session.sessionId) && !this.#disposed) {
      this.#push("session.title", session.sessionId, { title });
    }
    return { ok: true, title };
  }

  async rewindSession(params: {
    sessionId: string;
    turns?: number;
    keptTranscriptSummary?: string;
    totalVisibleTurns?: number;
    rollbackFiles?: boolean;
    includeOutsideRepo?: boolean;
  }) {
    const session = this.#sessions.get(params.sessionId);
    if (!session) throw new Error(`Unknown session: ${params.sessionId}`);
    if (this.#disposed || session.closing) {
      return { ok: false, message: "Session is closing." };
    }
    const busy = this.#busyReason(session);
    if (busy === "rewinding") {
      return { ok: false, message: "A rewind is already in progress." };
    }
    if (busy !== null) {
      return { ok: false, message: "Wait for the active turn to finish before rewinding." };
    }
    const requested = Math.max(1, Math.floor(Number(params.turns ?? 1) || 1));
    const knownTurns = knownUiTurns(session, params.totalVisibleTurns);
    const actualRewound = knownTurns > 0 ? Math.min(requested, knownTurns) : requested;
    const keptTurns = Math.max(0, knownTurns - actualRewound);
    const targetUiTurn = keptTurns + 1;
    const shouldRollbackFiles = params.rollbackFiles === true;
    const includeOutsideRepo = params.includeOutsideRepo === true;

    session.rewinding = true;
    try {
      while (session.capturingTurn) {
        await session.capturingTurn;
      }
      if (this.#disposed || this.#sessions.get(params.sessionId) !== session) {
        return { ok: false, message: "Session is closing." };
      }
      if (shouldRollbackFiles) {
        const preflight = await session.fileRollback.preflightRollback(targetUiTurn);
        if (!preflight.ok) {
          return { ok: false, filesOk: false, message: preflight.message ?? "File rollback unavailable." };
        }
      }

      this.#cancelPendingRecovery(session, "rewind");
      this.#clearPendingContinuations(session);
      session.autoResumeAttempt = 0;
      const keptProviderTurns = countKeptProviderTurns(session.turnStarts, keptTurns, session.providerTurns.length);

      this.#discardPreparedCompaction(session);
      const keptConversation = params.keptTranscriptSummary?.trim();
      if (keptTurns === 0 || keptConversation) {
        session.resumeFallbackContext = keptTurns > 0 ? keptConversation! : null;
        session.transcriptSummary = [];
      } else {
        dropTranscriptSummaryTurns(session.transcriptSummary, actualRewound);
      }

      // Forget the native conversation; the next turn starts a new one from the kept transcript.
      const reseed = async () => {
        // The open harness may only know this one conversation, so it has to go too.
        await this.#releaseSessionRuntime(session, "reaped");
        session.providerThread = null;
        session.hadPriorTurns = false;
        session.lastTokenUsage = null;
        session.compactFloor = 0;
        session.prepareFloor = 0;
        session.clientInstructionsAt = null;
        session.toldMode = null;
        session.awaitsCompaction = false;
        session.handoffContext =
          keptTurns > 0 ? knownConversation(session) : null;
        return "reseeded" as const;
      };

      const rollBack = async (): Promise<"native" | "reseeded"> => {
        const prevNativeId = session.providerThread?.nativeThreadRef?.nativeId ?? null;
        const ready = await this.#ensureReady(session).catch(() => null);
        // A pending handoff means the native conversation could not be reopened.
        if (!ready || !session.providerThread || session.handoffContext) return reseed();
        const targetTurn = keptProviderTurns ? session.providerTurns[keptProviderTurns - 1] : undefined;
        const checkpointId = CheckpointId.make(`cp:rewind:${Date.now()}`);
        const target: ProviderAdapter.ProviderAdapterRollbackTarget = targetTurn
          ? { type: "provider_turn", checkpointId, appRunOrdinal: keptTurns, providerTurn: targetTurn }
          : { type: "thread_start", checkpointId, appRunOrdinal: 0 };
        const rolled = await this.#runtime
          .runPromise(
            ready.entry.runtime
              .rollbackThread({
                providerThread: session.providerThread,
                target,
                providerThreadTurns: session.providerTurns,
              })
              .pipe(Effect.orElseSucceed(() => null)),
          )
          .catch(() => null);
        // Not every harness can roll back in place.
        if (!rolled?.providerThread) return reseed();
        const nextNativeId = rolled.providerThread.nativeThreadRef?.nativeId ?? null;
        this.#setProviderThread(session, rolled.providerThread);
        this.#push("provider_thread.updated", session.sessionId, {
          providerThreadId: rolled.providerThread.id,
          nativeThreadId: nextNativeId,
        });
        if (targetTurn && nextNativeId === prevNativeId) return "native";
        session.hadPriorTurns = false;
        session.lastTokenUsage = null;
        session.compactFloor = 0;
        session.prepareFloor = 0;
        if (nextNativeId !== prevNativeId) session.awaitsCompaction = false;
        if (!targetTurn || nextNativeId !== prevNativeId) {
          session.clientInstructionsAt = null;
          session.toldMode = null;
        }
        if (targetTurn) {
          session.handoffContext = knownConversation(session);
        }
        return nextNativeId === prevNativeId ? "native" : "reseeded";
      };

      let mode: "native" | "reseeded";
      if (!session.providerThread) {
        mode = await reseed();
      } else if (keptTurns > 0 && keptProviderTurns === session.providerTurns.length) {
        mode = "native"; // The dropped turns never reached the provider.
      } else if (keptTurns > 0 && !keptProviderTurns) {
        mode = await reseed(); // The boundary predates what this daemon saw of the conversation.
      } else {
        mode = await rollBack();
      }

      if (this.#disposed || this.#sessions.get(params.sessionId) !== session) {
        return { ok: false, message: "Session was closed during rewind." };
      }

      session.providerTurns = session.providerTurns.slice(0, keptProviderTurns ?? 0);
      session.turnStarts = session.turnStarts.filter((mark) => mark.uiTurn <= keptTurns);
      session.activeRunOrdinal = keptTurns;
      if ((session.clientInstructionsAt ?? 0) > keptTurns) session.clientInstructionsAt = null;
      // The note on the mode may have gone with the turns.
      session.toldMode = null;

      let fileMessage: string | undefined;
      let filesOk: boolean | undefined;
      if (shouldRollbackFiles) {
        const fileResult = await session.fileRollback.rollbackToBeforeTurn(targetUiTurn, {
          includeOutsideRepo,
        });
        fileMessage = fileResult.message;
        filesOk = fileResult.ok;
      } else {
        session.fileRollback.pruneFromTurn(targetUiTurn);
      }

      const result: {
        ok: boolean;
        filesOk?: boolean;
        rewound?: number;
        remainingTurns?: number;
        nativeThreadId?: string | null;
        mode?: "native" | "reseeded";
        reseeded?: boolean;
        message?: string;
      } = {
        ok: true,
        rewound: actualRewound,
        remainingTurns: keptTurns,
        nativeThreadId: session.providerThread?.nativeThreadRef?.nativeId ?? null,
        mode,
        reseeded: mode === "reseeded" || keptTurns === 0,
      };
      if (filesOk !== undefined) result.filesOk = filesOk;
      if (fileMessage !== undefined) result.message = fileMessage;
      return result;
    } finally {
      session.rewinding = false;
      if (this.#sessions.get(session.sessionId) === session && !this.#isBusy(session)) {
        this.#scheduleIdleReap(session);
        this.#dispatchNextContinuation(session);
      }
    }
  }

  async forkSession(params: {
    sessionId: string;
    title?: string;
    closeSource?: boolean;
    keepTurns?: number;
    totalVisibleTurns?: number;
    keptTranscriptSummary?: string;
    targetUserPrompt?: string;
  }) {
    const source = this.#sessions.get(params.sessionId);
    if (!source) throw new Error(`Unknown session: ${params.sessionId}`);
    if (this.#isBusy(source)) {
      throw new Error("Wait for the active turn to finish before forking.");
    }
    const knownTurns = knownUiTurns(source, params.totalVisibleTurns);
    const hasKeepTurns = typeof params.keepTurns === "number" && Number.isFinite(params.keepTurns);
    const keepTurns = hasKeepTurns
      ? Math.max(0, Math.min(Math.floor(params.keepTurns!), knownTurns))
      : knownTurns;
    const isHeadFork = !hasKeepTurns || keepTurns >= knownTurns;
    const slicedSummary =
      hasKeepTurns && !isHeadFork
        ? sliceTranscriptSummaryToTurns(source.transcriptSummary, keepTurns, knownTurns)
        : hasKeepTurns && keepTurns === 0
          ? []
          : [...source.transcriptSummary];
    const handoff =
      hasKeepTurns && keepTurns === 0
        ? ""
        : params.keptTranscriptSummary?.trim() ||
          (isHeadFork ? null : formatMessages(slicedSummary)) ||
          knownConversation(source) ||
          "";

    let forkedNativeThreadId: string | undefined;
    const keptProviderTurns = isHeadFork
      ? source.providerTurns.length
      : countKeptProviderTurns(source.turnStarts, keepTurns, source.providerTurns.length);
    const atHead = keptProviderTurns === source.providerTurns.length;
    const targetTurn = atHead || !keptProviderTurns ? undefined : source.providerTurns[keptProviderTurns - 1];
    if (source.providerThread && (isHeadFork || keepTurns > 0) && (atHead || targetTurn)) {
      const ready = await this.#ensureReady(source).catch(() => null);
      // A pending handoff means the native conversation could not be reopened: fork the transcript.
      if (ready?.entry.runtime.forkThread && source.providerThread && !source.handoffContext) {
        const forked = await this.#runtime
          .runPromise(
            ready.entry.runtime
              .forkThread({
                sourceProviderThread: source.providerThread,
                ...(source.providerTurns.length > 0 ? { sourceProviderTurns: source.providerTurns } : {}),
                ...(targetTurn ? { providerTurnId: targetTurn.id } : {}),
                ...(targetTurn && params.targetUserPrompt?.trim()
                  ? { message: { role: "user" as const, text: params.targetUserPrompt, attachments: [] } }
                  : {}),
                targetThreadId: ThreadId.make(`thread:fork-${NodeCrypto.randomUUID().slice(0, 8)}`),
                modelSelection: source.modelSelection,
                runtimePolicy: this.#policyFor(source),
              })
              .pipe(Effect.orElseSucceed(() => null)),
          )
          .catch(() => null);
        forkedNativeThreadId = forked?.nativeThreadRef?.nativeId ?? undefined;
      }
    }
    const created = await this.createSession({
      driver: source.driverKind,
      cwd: source.cwd,
      model: source.modelSelection.model,
      ...(source.preferredEffort ? { effort: source.preferredEffort } : {}),
      ...(source.preferredSpeed ? { speed: source.preferredSpeed } : {}),
      interactionMode: source.runtimePolicy.interactionMode,
      runtimeMode: source.runtimePolicy.runtimeMode,
      backgroundCompactionEnabled: source.backgroundCompactionEnabled,
      autoCompactPercent: source.autoCompactPercent,
      headless: source.headless,
      userPresent: source.userPresent,
      mediaEnabled: source.mediaEnabled,
      ...this.#clientSessionFields(source),
      ...(source.acpAgentId ? { acpAgentId: source.acpAgentId } : {}),
      ...(source.recoveryOverrides ? { recoveryConfig: source.recoveryOverrides } : {}),
      ...(forkedNativeThreadId ? { nativeThreadId: forkedNativeThreadId } : {}),
      ...(handoff ? { handoffContext: handoff } : {}),
      ...(params.title?.trim() ? { title: params.title, titleLocked: true } : {}),
    });
    const next = this.#sessions.get(created.sessionId);
    if (next) {
      next.mcpOverrides = new Map(source.mcpOverrides);
      next.rules = source.rules;
      // Without a native fork it is a new conversation.
      next.awaitsCompaction = Boolean(forkedNativeThreadId) && source.awaitsCompaction;
    }
    if (params.closeSource !== false) {
      await this.closeSession(source.sessionId);
    }
    return created;
  }

  async switchHarness(params: {
    sessionId: string;
    driver: string;
    model?: string;
    effort?: string;
    speed?: string;
    carryContext?: boolean;
    transcriptSummary?: string;
    backgroundCompactionEnabled?: boolean;
    autoCompactPercent?: number | null;
    recoveryConfig?: TurnRecoveryConfigOverrides;
  }) {
    const source = this.#sessions.get(params.sessionId);
    if (!source) throw new Error(`Unknown session: ${params.sessionId}`);
    if (this.#isBusy(source)) {
      throw new Error("Wait for the active turn to finish before switching harnesses.");
    }
    const carry = params.carryContext !== false;
    const handoff = carry
      ? params.transcriptSummary?.trim() || knownConversation(source) || undefined
      : undefined;
    const created = await this.createSession({
      sessionId: source.sessionId,
      driver: params.driver,
      cwd: source.cwd,
      ...(params.model ? { model: params.model } : {}),
      ...(params.effort ? { effort: params.effort } : {}),
      ...(params.speed ? { speed: params.speed } : {}),
      interactionMode: source.runtimePolicy.interactionMode,
      runtimeMode: source.runtimePolicy.runtimeMode,
      backgroundCompactionEnabled:
        typeof params.backgroundCompactionEnabled === "boolean"
          ? params.backgroundCompactionEnabled
          : source.backgroundCompactionEnabled,
      autoCompactPercent:
        params.autoCompactPercent !== undefined ? params.autoCompactPercent : source.autoCompactPercent,
      ...((params.recoveryConfig ?? source.recoveryOverrides) != null
        ? { recoveryConfig: (params.recoveryConfig ?? source.recoveryOverrides)! }
        : {}),
      headless: source.headless,
      userPresent: source.userPresent,
      mediaEnabled: source.mediaEnabled,
      ...this.#clientSessionFields(source),
      ...(handoff ? { handoffContext: handoff } : {}),
      ...(source.title !== "eixo"
        ? { title: source.title, ...(source.titleSource === "manual" ? { titleLocked: true } : {}) }
        : {}),
    });
    const next = this.#sessions.get(created.sessionId);
    if (next) {
      next.mcpOverrides = new Map(source.mcpOverrides);
    }
    if (created.sessionId !== source.sessionId) {
      await this.closeSession(source.sessionId);
    }
    return created;
  }

  /** What a session that takes over from `source` keeps of what its client asked for. */
  #clientSessionFields(source: TuiSession) {
    return {
      ...(source.parentSessionId ? { parentSessionId: source.parentSessionId } : {}),
      environment: source.environment,
      inheritSkills: source.inheritSkills,
      inheritMcp: source.inheritMcp,
      toolset: source.toolset,
      clientTools: source.clientTools,
      instructions: source.clientInstructions,
    };
  }

  /**
   * Changes the client's tools and instructions of an open session. Harnesses read their tools when
   * they start, so an idle one is put to sleep and reopens the same conversation on the next turn.
   */
  async setClientTools(params: {
    sessionId: string;
    clientTools?: ReadonlyArray<ClientToolDefinition>;
    instructions?: string | null;
    notice?: string | null;
  }) {
    const session = this.#sessions.get(params.sessionId);
    if (!session) throw new Error(`Unknown session: ${params.sessionId}`);
    const clientTools = parseClientTools(params.clientTools);
    const instructions = params.instructions?.trim() || null;
    if (JSON.stringify(clientTools) !== JSON.stringify(session.clientTools)) {
      session.clientTools = clientTools;
      session.toolsStale = session.activeRuntime !== null || session.opening !== null;
    }
    if (instructions !== session.clientInstructions) {
      session.clientInstructions = instructions;
      session.clientInstructionsAt = null;
      session.toldMode = null;
    }
    session.clientNotice = params.notice?.trim() || null;
    if (!this.#isBusy(session) && !session.opening) await this.#reopenForNewTools(session);
    return { ok: true, applied: !session.toolsStale };
  }

  /** Puts a harness that still has the old tools to sleep, unless that would kill background work. */
  async #reopenForNewTools(session: TuiSession): Promise<void> {
    if (!session.toolsStale || session.activeTurnId !== null) return;
    if (session.backgroundTasks.length > 0 || session.pendingContinuations.length > 0) return;
    session.toolsStale = false;
    if (session.activeRuntime) await this.#releaseSessionRuntime(session, "reaped");
  }

  /** Passes the client's answer on to the agent that is waiting for it. */
  answerClientTool(params: { sessionId: string; callId: string; text?: string; isError?: boolean }) {
    const session = this.#sessions.get(params.sessionId);
    const result: ClientToolResult = {
      text: typeof params.text === "string" ? params.text : "",
      ...(params.isError === true ? { isError: true } : {}),
    };
    return { ok: session?.clientCalls.answer(params.callId, result) ?? false };
  }

  /** Fails the calls of a session whose client is gone. */
  rejectClientCalls(sessionId: string, reason: string): void {
    this.#sessions.get(sessionId)?.clientCalls.rejectAll(reason);
  }

  async usageSummary(params: { sessionId?: string; driver?: string; cwd?: string; fresh?: boolean }) {
    const session = params.sessionId ? this.#sessions.get(params.sessionId) : undefined;
    const driverKind = normalizeDriverArg(params.driver ?? session?.driverKind ?? "antigravity");
    const cwd = params.cwd ?? session?.cwd ?? process.cwd();
    if (!SAFE_BUILTIN_USAGE_DRIVERS.has(driverKind)) {
      return {
        driver: driverKind,
        oscApp: driverToOscApp(driverKind),
        source: null,
        windows: [],
        quotaPill: null,
        unavailable: {
          reason: "unsupported",
          message: "Built-in quota limits are only enabled for official provider APIs (Antigravity, Codex, Claude, Cursor).",
        },
        tokenUsage: session?.lastTokenUsage ?? null,
        ...(session ? { sessionUsage: { ...session.sessionUsage } } : {}),
        checkedAt: new Date().toISOString(),
      };
    }
    const matchesSession = session !== undefined && session.driverKind === driverKind;
    const instance = await this.#ensureInstance(driverKind, matchesSession ? session?.acpAgentId : undefined);
    // Probe snapshot first so cold drivers (e.g. Antigravity) mark `installed` + `auth` before
    // `refreshUsage` checks them; otherwise `refreshUsage` exits early as a no-op on cold start.
    let snap = await this.#refreshSnapshot(instance, cwd, { waitForModels: false });
    if (instance.snapshot.refreshUsage && (params.fresh !== false || (snap.usageLimits?.windows?.length ?? 0) === 0)) {
      const prevCheckedAt = snap.usageLimits?.checkedAt ?? null;
      await this.#runtime
        .runPromise(instance.snapshot.refreshUsage({ fresh: params.fresh !== false }).pipe(Effect.ignore))
        .catch(() => {});
      // Antigravity forks `agy usage --json` into a background FiberHandle and returns immediately;
      // wait briefly for the updated `usageLimits` to land in the snapshot before responding.
      const waitDeadline = Date.now() + (driverKind === "antigravity" ? 8_000 : 0);
      for (;;) {
        const nextSnap = await this.#runtime
          .runPromise(instance.snapshot.getSnapshot.pipe(Effect.orElseSucceed(() => null)))
          .catch(() => null);
        if (nextSnap) {
          snap = nextSnap;
          const got = nextSnap.usageLimits;
          const arrived =
            got !== undefined &&
            (prevCheckedAt === null || got.checkedAt !== prevCheckedAt || params.fresh === false);
          if (arrived) break;
        }
        if (Date.now() >= waitDeadline) break;
        await new Promise((r) => setTimeout(r, 120));
      }
    }
    const limits = snap.usageLimits ?? null;
    const cursorDashboard =
      driverKind === "cursor" && (limits?.windows?.length ?? 0) === 0
        ? await this.#fetchCursorDashboardUsageIfNeeded(params.fresh !== false)
        : null;
    const cacheKey = this.#instanceCacheKey(driverKind, matchesSession ? session?.acpAgentId : undefined);
    this.#lastUsageRefreshMs.set(cacheKey, Date.now());
    if (matchesSession) session.cachedUsageLimits = limits;
    const payload = serializeUsagePayload(
      driverKind,
      this.#limitsToShow(driverKind, matchesSession ? session.acpAgentId : undefined, limits),
      matchesSession ? session.lastTokenUsage : null,
      matchesSession ? session.sessionUsage : null,
      cursorDashboard,
    );
    if (matchesSession) {
      this.#push("usage.updated", session.sessionId, payload);
    }
    return payload;
  }

  /** `replaced`: another session takes over the id, so viewers have something left to look at. */
  async closeSession(sessionId: string, options: { readonly replaced?: boolean } = {}) {
    const session = this.#sessions.get(sessionId);
    if (!session) return { closed: false };
    // Forget the session first: a start in flight must not revive it, nor may this close, which
    // takes a while, remove a newer session that reuses the id.
    this.#sessions.delete(sessionId);
    this.#askedForSecret.delete(sessionId);
    session.clientCalls.rejectAll("This session was closed.");
    this.#forgetAllRequests(session);
    if (!options.replaced) this.#push("session.closed", sessionId, {});
    session.startEpoch += 1;
    this.#clearIdleTimers(session);
    this.#clearDetachedWatch(session);
    session.activeRuntime?.pruneEmittedText?.(session.sessionId);
    this.#cancelPendingRecovery(session, "session_closed", false);
    this.#discardPreparedCompaction(session);
    this.#clearPendingContinuations(session);
    this.#mcpTokens.delete(session.mcpToken);
    session.mcpProviderSessionId = null;
    this.#commandOutput.unsubscribeSession(sessionId);
    await this.#releaseSessionRuntime(session, "cold");
    if (![...this.#sessions.values()].some((s) => s.cwd === session.cwd)) this.#disposeLazyMcpClients(session.cwd);
    if (!this.#sessions.has(sessionId)) {
      await this.#runtime
        .runPromise(
          Effect.gen(function* () {
            const mcpSessions = yield* McpProviderSessions.McpProviderSessions;
            yield* mcpSessions.clear(session.threadId);
          }).pipe(Effect.ignore),
        )
        .catch(() => {});
    }
    for (const logPath of session.backgroundTaskLogs.values()) {
      try {
        NodeFS.rmSync(logPath, { force: true });
      } catch {}
    }
    session.backgroundTaskLogs.clear();
    session.backgroundTaskLogByItem.clear();
    for (const rec of session.subagents.values()) {
      if (rec.flushTimer) clearTimeout(rec.flushTimer);
      if (rec.logPath && !rec.external) {
        try {
          NodeFS.rmSync(rec.logPath, { force: true });
        } catch {}
      }
    }
    session.subagents.clear();
    session.subagentByChildThread.clear();
    session.fileRollback.clear();
    return { closed: true };
  }

  async dispose(): Promise<void> {
    if (this.#disposed) return;
    this.#disposed = true;
    if (this.#netTimer) clearInterval(this.#netTimer);
    if (this.#diskHygieneTimer) {
      clearTimeout(this.#diskHygieneTimer);
      this.#diskHygieneTimer = null;
    }
    for (const timer of this.#continuationDelayTimers.keys()) {
      clearTimeout(timer);
    }
    this.#continuationDelayTimers.clear();
    for (const flow of this.#authFlows.values()) {
      await this.#runtime.runPromise(Fiber.interrupt(flow.fiber)).catch(() => {});
    }
    this.#authFlows.clear();
    if (this.#continuationFiber) {
      await this.#runtime.runPromise(Fiber.interrupt(this.#continuationFiber)).catch(() => {});
      this.#continuationFiber = null;
    }
    for (const sid of Array.from(this.#sessions.keys())) {
      await this.closeSession(sid).catch(() => {});
    }
    await this.#mcpEndpoint.close();
    this.#mcpTokens.clear();
    this.#mcpToolCache.clear();
    for (const c of this.#lazyMcpClients.values()) {
      c.dispose();
    }
    this.#lazyMcpClients.clear();
    for (const entry of Array.from(this.#loadedInstances.values())) {
      await this.#runtime.runPromise(Scope.close(entry.scope, Exit.void)).catch(() => {});
    }
    this.#loadedInstances.clear();
    await this.#runtime.dispose().catch(() => {});
  }
}
