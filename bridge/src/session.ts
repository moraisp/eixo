// What the bridge knows about one session, and small questions about it.
import {
  ProviderInstanceId,
  RunId,
  ProviderTurnId,
  ThreadId,
  type ModelSelection,
  type OrchestrationV2AppThread,
  type OrchestrationV2ProviderThread,
  type OrchestrationV2ProviderTurn,
  type OrchestrationV2TurnItem,
  type ProviderOptionDescriptor,
  type RuntimeMode,
  type ServerProviderModel,
  type ServerProviderUsageLimits,
} from "@t3tools/contracts";
import * as ProviderAdapter from "@t3tools/provider-core/server/ProviderAdapter";
import * as ProviderContinuationRequests from "@t3tools/provider-core/server/ProviderContinuationRequests";
import * as Fiber from "effect/Fiber";
import * as Scope from "effect/Scope";
import { make as makeMcpToolExposure } from "../../vendor/t3code/apps/server/src/mcp/McpToolExposure.ts";
import { type OrchestratorConfig } from "./modelResolver.ts";
import { type HarnessCommand } from "./slashRouter.ts";
import { type SearchableTool } from "./skillsMcpBridge.ts";
import { type BackgroundTaskSnapshot, type DetachedCommand } from "./backgroundTasks.ts";
import { type FittedHandoff } from "./handoff.ts";
import { type SubagentLiveRecord } from "./subagentTranscript.ts";
import { type TodoStepSnapshot, type TodoSyncHintReason } from "./todoSync.ts";
import { type SessionRules } from "./ruleManager.ts";
import { PendingClientCalls, type ClientToolDefinition } from "./clientTools.ts";
import { type Grant, type PermissionMode } from "./permissionPolicy.ts";
import { type ItemDetails } from "./itemDetails.ts";
import { UserRequests } from "./userRequests.ts";
import { type SessionToolset } from "./leanHarness.ts";
import { type TuiIdleCompactionMode } from "./tuiProviderHost.ts";
import { type TurnFailureInfo, type TurnRecoveryConfigOverrides, type TurnRecoveryKind } from "./turnRecovery.ts";
import { type NormalizedTokenUsage, type SessionTitleSource, type TurnStartMark } from "./presenter.ts";
import { type SessionFileRollbackStore } from "./fileRollback.ts";
import type { TurnFoldReplyEntry } from "@t3tools/shared/turnFoldReplies";
import { formatMessages } from "./handoff.ts";
import type { SessionUsageTotals } from "./usage.ts";

export type PushEvent = (
  event: string,
  sessionId: string | null,
  payload: unknown,
  targetClientId?: string,
) => void;

export interface ToolText {
  readonly text: string;
  readonly isError: boolean;
}

export interface ActiveRuntimeEntry {
  readonly driverKind: string;
  readonly shared: boolean;
  readonly scope: Scope.Closeable;
  readonly runtime: ProviderAdapter.ProviderAdapterSessionRuntime;
  eventFiber: Fiber.Fiber<unknown, unknown> | null;
  readonly attachedSessions: Set<string>;
  /** Removes any buffered streaming text deltas belonging to a session when its turn or session ends. */
  pruneEmittedText?: (sessionId: string) => void;
  /** Sessions that wait for the process to let go of their thread. */
  unloading: number;
  releasing: boolean;
  lastActivityMs: number;
}

export interface ReadySession {
  readonly entry: ActiveRuntimeEntry;
  readonly wasReaped: boolean;
  readonly replaced: boolean;
}

export interface TuiSession {
  readonly sessionId: string;
  readonly threadId: ThreadId;
  readonly driverKind: string;
  readonly instanceId: ProviderInstanceId;
  readonly cwd: string;
  readonly acpAgentId: string | undefined;
  readonly createdAt: string;
  appThread: OrchestrationV2AppThread;
  modelSelection: ModelSelection;
  runtimePolicy: ProviderAdapter.ProviderAdapterRuntimePolicy;
  providerThread: OrchestrationV2ProviderThread | null;
  activeRuntime: ActiveRuntimeEntry | null;
  harnessState: "cold" | "warm" | "running" | "reaped" | "error";
  activeTurnId: RunId | null;
  activeProviderTurnId: ProviderTurnId | null;
  pendingInterrupt: boolean;
  /** Unique per open session instance so reopening the same sessionId never collides on attemptId. */
  readonly runNonce: string;
  /** Strictly monotonic per-execution counter (never reset by rewind) for runId, attemptId, and rootNodeId. */
  nextRunExecutionSeq: number;
  activeRunOrdinal: number;
  activeProviderTurnOrdinal: number;
  pendingRequests: Set<string>;
  pendingRequestDetails: Map<string, Record<string, unknown>>;
  pendingRuntimeRequests: Map<string, Record<string, unknown>>;
  /** Requests whose details are still to come. The timer shows them without. */
  readonly heldRequests: Map<string, ReturnType<typeof setTimeout>>;
  /** Requests that the mode answered, so the client never saw them. */
  readonly silentRequests: Set<string>;
  /** Requests of the bridge itself. */
  readonly userRequests: UserRequests;
  /** What the user allowed for the session, until the mode changes. */
  readonly grants: Set<Grant>;
  /** The harness keeps such an answer itself, and only forgets it when it is reopened. */
  harnessHoldsGrants: boolean;
  /** The mode that the running turn started with. */
  turnMode: PermissionMode | null;
  /** The mode that the agent was told last. */
  toldMode: PermissionMode | null;
  completedAssistantIds: Set<string>;
  itemDetailCache: ItemDetails;
  lastActivityMs: number;
  idleTimer: ReturnType<typeof setTimeout> | null;
  recoveryTimer: ReturnType<typeof setTimeout> | null;
  pendingRecovery: {
    readonly kind: TurnRecoveryKind;
    readonly reason: string;
    readonly attempt: number;
    readonly maxAttempts: number;
    readonly retryAtMs: number;
    readonly resetAt: string | null;
    readonly reopenRuntime: boolean;
    readonly message: string;
  } | null;
  autoResumeAttempt: number;
  lastUsageLimitResetAt: string | null;
  recoveryOverrides: TurnRecoveryConfigOverrides | null;
  lastFailure: TurnFailureInfo | null;
  canResumeRuntime: boolean;
  handoffContext: string | null;
  /** Transcript to hand over if the native conversation cannot be reopened. */
  resumeFallbackContext: string | null;
  /** What the handoff had to leave out, until the user is told. */
  handoffLoss: FittedHandoff["loss"];
  pendingPromptText: string;
  lastAssistantTextByItem: Map<string, string>;
  lastReasoningTextByItem: Map<string, string>;
  cachedModels: ReadonlyArray<ServerProviderModel>;
  cachedDescriptors: ReadonlyArray<ProviderOptionDescriptor>;
  cachedSlashCommands: ReadonlyArray<HarnessCommand>;
  cachedSkills: ReadonlyArray<{ readonly name: string; readonly description?: string | null | undefined }>;
  cachedUsageLimits: ServerProviderUsageLimits | null;
  preferredEffort: string | null;
  preferredSpeed: string | null;
  orchestratorConfig: OrchestratorConfig | null;
  title: string;
  titleSource: SessionTitleSource;
  titleGenerated: boolean;
  lastTokenUsage: NormalizedTokenUsage | null;
  turnLastTokenUsage: NormalizedTokenUsage | null;
  sessionUsage: SessionUsageTotals;
  backgroundCompactionEnabled: boolean;
  /** Explicit user target percentage (20..95), or null for the harness's own tuned default ("auto"). */
  autoCompactPercent: number | null;
  /** Session-level override for idle compaction mode (falls back to settings.json). */
  idleCompactionModeOverride: TuiIdleCompactionMode | null;
  /** Codex compaction config changed while a turn was running; refresh when idle. */
  codexCompactionDirty: boolean;
  /** Whether a custom autoCompactWindow / CLAUDE_CODE_AUTO_COMPACT_WINDOW was applied to the live Claude process. */
  claudeCustomCompactWindowApplied: boolean;
  /** Claude autoCompactPercent was reset to Auto while busy; recycle runtime cleanly when idle. */
  claudeCompactionDirty: boolean;
  /** Set by the E2E checks, which cannot afford to fill a real window: compact at this many tokens. */
  autoCompactTokens: number | null;
  /** Where the harness compacts by itself, stopping the turn for it, when it tells. */
  harnessCompactPoint: number | undefined;
  /** The context is not compacted again below this size; "measure" waits for the first size after a compaction. */
  compactFloor: number | "measure";
  /** No copy is prepared below this size, because the harness could not make or use the last one. */
  prepareFloor: number;
  bgCompactionState: "idle" | "preparing" | "ready" | "applying";
  autoCompacting: boolean;
  autoCompactDone: PromiseWithResolvers<void> | null;
  prevRunUsedTokens: number | null;
  lastTurnGrowth: number;
  preparedCompaction: {
    prepared: ProviderAdapter.ProviderAdapterPreparedCompaction;
    sourceModelSelection: ModelSelection;
    usedTokensAtCut: number;
  } | null;
  preparingCompaction: boolean;
  /** The compaction that runs: the size before it, and whether the harness showed it to the user. */
  compaction: { readonly usedTokens: number | undefined; reported: boolean } | null;
  startingTurn: boolean;
  /** True while `session.rewind` is running so concurrent turns or rewinds cannot race. */
  rewinding: boolean;
  /** Serializes in-flight pre-turn rollback captures so an interrupted capture cannot overwrite or discard a replacement turn's snapshot. */
  capturingTurn: Promise<void> | null;
  /** Per-turn workspace & outside-repo file rollback store. */
  readonly fileRollback: SessionFileRollbackStore;
  /** Changes whenever a turn start is stopped or replaced, so a start in flight can tell. */
  startEpoch: number;
  opening: Promise<ReadySession> | null;
  /** Changes whenever the harness is let go, so one that is still opening can tell that nobody wants it. */
  openAttempt: number;
  closing: Promise<void> | null;
  /** The harness was asked to stop a turn and has not answered yet, though the turn may have ended. */
  stopping: Promise<void> | null;
  hadPriorTurns: boolean;
  mcpToken: string;
  mcpProviderSessionId: string | null;
  mcpRegistered: boolean;
  lastDisabledSkills: ReadonlyArray<string>;
  lastDisabledAgentMcpServers: ReadonlyArray<string>;
  lastDirectMcpServers: ReadonlyArray<string>;
  mcpExposure: ReturnType<typeof makeMcpToolExposure> | null;
  mcpToolList: ReadonlyArray<SearchableTool>;
  hasDeferredMcpServers: boolean;
  mcpOverrides: Map<string, { enabled?: boolean; deferred?: boolean }>;
  transcriptSummary: Array<{ role: "user" | "assistant"; text: string }>;
  providerTurns: Array<OrchestrationV2ProviderTurn>;
  turnStarts: Array<TurnStartMark>;
  turnFoldEntries: Array<TurnFoldReplyEntry>;
  /** The tools of the running turn. Only a command that still runs is kept, as outputs can be long. */
  turnTools: Map<string, OrchestrationV2TurnItem | null>;
  toolBucketByItem: Map<string, string>;
  toolBucketCounts: Map<string, number>;
  lastBgLogProbeByItem: Map<string, number>;
  lastModelRefreshMs: number;
  lastPushedModelsKey: string | null;
  contextAuditTurns: Array<{
    readonly turnOrdinal: number;
    readonly rawText: string;
    readonly wrappedText: string;
    readonly hadHandoff: boolean;
  }>;
  nextTimelineSeq: number;
  timelineSeqByItem: Map<string, number>;
  turnStepPhase: number;
  commandStepPhaseByItem: Map<string, number>;
  latestTodos: ReadonlyArray<TodoStepSnapshot>;
  todosSyncHintReason: Exclude<TodoSyncHintReason, "steer"> | null;
  supersededPlanIds: Set<string>;
  pendingContinuations: Array<ProviderContinuationRequests.ProviderContinuationRequest>;
  pendingBackgroundTaskCount: number;
  backgroundTasks: Array<BackgroundTaskSnapshot>;
  midTurnBgCommands: Map<string, DetachedCommand>;
  /** Looks whether the commands in there still run, while there are some of agy. */
  detachedWatch: ReturnType<typeof setTimeout> | null;
  /** The command of agy that the user stopped last. agy starts a turn for its end, but says nothing in it. */
  stoppedCommand: { readonly itemId: string; readonly at: number } | null;
  readonly stoppedTaskIds: Set<string>;
  /** The turn that we ended because agy had nothing to say in it. */
  silentTurnId: string | null;
  backgroundTaskStartedAt: Map<string, number>;
  backgroundTaskLogs: Map<string, string>;
  backgroundTaskLogByItem: Map<string, string>;
  subagents: Map<string, SubagentLiveRecord>;
  subagentByChildThread: Map<string, string>;
  headless: boolean;
  /** Someone can answer questions and type secrets. Also true for an executor, whose requests are passed on. */
  userPresent: boolean;
  /** The runtime modes that the harness has here. Empty if it names none, so all of them. */
  runtimeModes: ReadonlyArray<RuntimeMode>;
  /** Cursor's commands do not say which session they belong to, so we go by the last one we let run. */
  lastShellCommand: string | null;
  /** What the user already decided in Cursor's hook about a call to one of our tools, by `toolCallKey`. */
  readonly earlyAnswers: Map<string, ToolText | "allowed">;
  mediaEnabled: boolean;
  /** The user's standing instructions. Null until the harness opens for the first time, fixed from then on. */
  rules: SessionRules | null;
  /** Claude reopened a conversation with the system prompt it had recorded, and keeps that until it compacts. */
  awaitsCompaction: boolean;
  readonly parentSessionId: string | null;
  /** Extra variables for the harness process. */
  readonly environment: Record<string, string>;
  /** Whether the user's skills and MCP servers are offered here. */
  readonly inheritSkills: boolean;
  readonly inheritMcp: boolean;
  readonly toolset: SessionToolset;
  /** Tools answered by the client that owns this session. */
  clientTools: ReadonlyArray<ClientToolDefinition>;
  readonly clientCalls: PendingClientCalls;
  /** Client text for the front of the first prompt, repeated when the harness loses its context. */
  clientInstructions: string | null;
  /** The prompt (1-based, as the user sees them) that carried them, or null while they are unsent. */
  clientInstructionsAt: number | null;
  /** Client text for the next prompt only. */
  clientNotice: string | null;
  /** The open harness was started with other tools, so it has to be reopened before the next turn. */
  toolsStale: boolean;
  /** Texts of steers, for clients that did not send them. */
  steerTexts: Map<string, string>;
}

/** Whether the harness's own conversation has anything in it. */
export function hasSpoken(session: TuiSession): boolean {
  return session.hadPriorTurns || session.activeRunOrdinal > 0;
}

/** The conversation as far as the daemon knows it: what its client handed over, and the messages since. */
export function knownConversation(session: TuiSession): string | null {
  return [session.resumeFallbackContext, formatMessages(session.transcriptSummary)].filter(Boolean).join("\n\n") || null;
}

/** How many turns the user sees; the TUI knows best, since history can predate this daemon. */
export function knownUiTurns(session: TuiSession, totalVisibleTurns: number | undefined): number {
  const visible = Math.floor(Number(totalVisibleTurns ?? 0) || 0);
  return visible > 0 ? visible : (session.turnStarts.at(-1)?.uiTurn ?? 0);
}

/** The harness reported a smaller context since the compaction began, so that size can be trusted. */
export function contextShrank({ compaction, lastTokenUsage }: TuiSession): boolean {
  return compaction?.usedTokens !== undefined && lastTokenUsage !== null && lastTokenUsage.usedTokens < compaction.usedTokens;
}
