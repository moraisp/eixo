// A scriptable harness for Bridge tests: no processes, no network, and every call is recorded.
import * as NodeFS from "node:fs";
import * as NodeOS from "node:os";
import * as NodePath from "node:path";

import type { ServerProviderModel, ServerProviderUsageLimits } from "@t3tools/contracts";
import * as McpProviderSessions from "@t3tools/provider-core/server/McpProviderSessions";
import * as ProviderContinuationRequests from "@t3tools/provider-core/server/ProviderContinuationRequests";
import * as Effect from "effect/Effect";
import * as Queue from "effect/Queue";
import * as Stream from "effect/Stream";

import { Bridge } from "../src/bridge.ts";
import type { CursorCompactionInspector } from "../src/cursorCompaction.ts";

// Keep tests off this machine: no real home, and no session bus to set systemd limits through.
const HOME = NodeFS.mkdtempSync(NodePath.join(NodeOS.tmpdir(), "eixo-bridge-home-"));
process.env.HOME = HOME;
delete process.env.XDG_RUNTIME_DIR;
delete process.env.DBUS_SESSION_BUS_ADDRESS;
process.once("exit", () => NodeFS.rmSync(HOME, { recursive: true, force: true }));

const MODE_NOTE = /<permission_mode>(\w+)\..*<\/permission_mode>\n\n/u;

export interface FakeRuntime {
  /** The provider turn in progress, as the harness sees it. */
  active: { readonly id: string; readonly input: any } | null;
  emit(event: Record<string, unknown>): Promise<void>;
  finish(status?: "completed" | "failed" | "interrupted", turn?: Record<string, unknown>): Promise<void>;
  /** The harness process dies. */
  crash(message: string): Promise<void>;
}

export class FakeHarness {
  readonly kind: string;
  /** Knobs. */
  openMs = 0;
  openGate: PromiseWithResolvers<void> | null = null;
  openStarted: PromiseWithResolvers<void> | null = null;
  closeMs = 0;
  /** How long an instance takes until it says what the harness can do. */
  snapshotMs = 0;
  /** How long the check takes that an instance starts when it is loaded. */
  firstCheckMs = 0;
  failStart = false;
  failResume = false;
  canCompact = false;
  /** The size of the model's context, if it says. */
  contextWindow: number | undefined = undefined;
  /** Compacts a copy, as Claude does: how each try ends. Without it the harness cannot do that. */
  prepare: (() => Promise<Record<string, unknown> | null>) | null = null;
  /** The harness refuses to move to its copy. */
  refuseCopy = false;
  /** The harness consumes its prepared copy itself (like Pi), so it exposes no `applyPreparedCompaction`. */
  noApply = false;
  /** Where the harness says that it compacts by itself. */
  compactionPoint: number | undefined;
  /** What the harness says about its quota. */
  limits: ServerProviderUsageLimits | undefined;
  /** The commands that the harness says it has. */
  commands: ReadonlyArray<{ readonly name: string }> = [];
  /** The models that the harness advertises in its snapshot. */
  models: ReadonlyArray<ServerProviderModel> = [
    { slug: "m1", name: "M1", isCustom: false, isDefault: true, capabilities: null },
  ];
  /** Stops a single background task. Without it the harness cannot do that. */
  stopTask: ((taskId: string) => void) | null = null;
  /** All sessions share one process, as with Codex. Letting go of a thread takes until its `unloads` is called. */
  shared = false;
  readonly unloads: Array<() => void> = [];
  /** What happened. */
  readonly runtimes: Array<FakeRuntime> = [];
  /** Without the note on the permission mode, which `modeNotes` has. */
  readonly prompts: Array<string> = [];
  /** What each prompt said about the permission mode, or null. */
  readonly modeNotes: Array<string | null> = [];
  /** The rules that the adapter would find in the policy of each prompt, or null. */
  readonly rules: Array<string | null> = [];
  /** The launch arguments of each instance, or null for the usual ones. */
  readonly launches: Array<string | null> = [];
  /** The variables that each instance gets on top of the daemon's own. */
  readonly environments: Array<ReadonlyArray<{ readonly name: string; readonly value: string }>> = [];
  /** What the upstream adapters get from the bridge to start harnesses with. */
  services: any = null;
  /** What the bridge answered to requests. */
  readonly responses: Array<Record<string, unknown>> = [];
  readonly rollbacks: Array<string> = [];
  readonly forks: Array<string> = [];
  readonly steers: Array<string> = [];
  prepared = 0;
  applied = 0;
  discarded = 0;
  lastOpenBackgroundCompaction: boolean | null = null;
  closed = 0;
  instancesClosed = 0;
  snapshots = 0;
  interrupts = 0;
  /** What a stop waits for before it is done. */
  stopping: Promise<void> | undefined;
  threads = 0;
  resumes = 0;
  /** What an adapter would read to configure the harness: the MCP endpoint, its token and the switches. */
  mcpSession: (sessionId: string) => Promise<any> = async () => undefined;
  /** The runtime policy the last thread was opened with. */
  policy: any = null;
  offerContinuation: (request: Record<string, unknown>) => Promise<void> = async () => {};
  #turns = 0;

  constructor(kind = "fake") {
    this.kind = kind;
  }

  get runtime(): FakeRuntime {
    return this.runtimes.at(-1)!;
  }

  driver(): any {
    const self = this;
    return {
      driverKind: this.kind,
      metadata: { displayName: this.kind },
      defaultConfig: () => ({}),
      create: (input: any) =>
        Effect.gen(function* () {
          const continuations: any = yield* ProviderContinuationRequests.ProviderContinuationRequests;
          const mcpSessions: any = yield* McpProviderSessions.McpProviderSessions;
          self.services = yield* Effect.context();
          self.launches.push(input.config.launchArgs ?? null);
          self.environments.push(input.environment);
          self.mcpSession = (sessionId) => Effect.runPromise(mcpSessions.read(`thread:${sessionId}`));
          self.offerContinuation = (request) => Effect.runPromise(continuations.offer(request));
          yield* Effect.addFinalizer(() => Effect.sync(() => void (self.instancesClosed += 1)));
          const checkedFrom = Date.now() + self.firstCheckMs;
          const snapshot = {
            driver: self.kind,
            installed: true,
            status: "ready",
            auth: { status: "authenticated" },
            models: self.models,
            slashCommands: self.commands,
            checkedAt: new Date().toISOString(),
          };
          return {
            instanceId: input.instanceId,
            driverKind: self.kind,
            displayName: self.kind,
            auth: {
              subscribe: () => Stream.never,
              logout: (stop: Effect.Effect<void>) => stop.pipe(Effect.as({ phase: "idle" })),
            },
            snapshot: {
              isAwaitingFirstCheck: Effect.sync(() => Date.now() < checkedFrom),
              refresh: Effect.suspend(() => {
                self.snapshots += 1;
                return Effect.sleep(self.snapshotMs);
              }),
              getSnapshot: Effect.sync(() => ({ ...snapshot, models: self.models, usageLimits: self.limits })) },
            textGeneration: { generateThreadTitle: () => Effect.succeed({ title: "t" }) },
            orchestrationAdapter: {
              getCapabilities: () => Effect.succeed({
                  sessions: { supportsMultipleProviderThreadsPerSession: self.shared },
                  turns: { supportsNativeResume: true } }),
              openSession: (open: any) => self.#openSession(open),
            },
          };
        }),
    };
  }

  #openSession(open: any) {
    const self = this;
    return Effect.gen(function* () {
      self.openStarted?.resolve();
      if (open.backgroundCompaction) {
        self.lastOpenBackgroundCompaction = yield* open.backgroundCompaction;
      }
      if (self.openGate) yield* Effect.promise(() => self.openGate!.promise);
      if (self.openMs > 0) yield* Effect.sleep(self.openMs);
      const events: any = yield* Queue.unbounded<any, any>();
      yield* Effect.addFinalizer(() =>
        Effect.sleep(self.closeMs).pipe(Effect.andThen(Effect.sync(() => void (self.closed += 1)))),
      );
      const emit = (event: Record<string, unknown>) => Effect.runPromise(Queue.offer(events, event)).then(() => {});
      const runtime: FakeRuntime = {
        active: null,
        emit,
        finish: async (status = "completed", turn = {}) => {
          const { id, input } = runtime.active!;
          runtime.active = null;
          const providerThreadId = input.providerThread.id;
          await emit({
            type: "provider_turn.updated",
            threadId: input.threadId,
            providerTurn: { id, providerThreadId, status, ...turn },
          });
          await emit({
            type: "turn.terminal",
            providerThreadId,
            providerTurnId: id,
            status,
            failure: turn.failure ?? null,
          });
        },
        crash: (message) => Effect.runPromise(Queue.fail(events, new Error(message))).then(() => {}),
      };
      self.runtimes.push(runtime);

      const startTurn = (input: any) =>
        Effect.gen(function* () {
          if (self.failStart) return yield* Effect.fail(new Error("overloaded"));
          if (runtime.active) return yield* Effect.fail(new Error("previous turn still active"));
          self.#turns += 1;
          const id = `turn-${self.#turns}`;
          runtime.active = { id, input };
          self.modeNotes.push(MODE_NOTE.exec(input.message.text)?.[1] ?? null);
          self.prompts.push(input.message.text.replace(MODE_NOTE, ""));
          self.rules.push(input.runtimePolicy.tuiRules ?? null);
          yield* Queue.offer(events, {
            type: "provider_turn.updated",
            threadId: input.threadId,
            providerTurn: { id, providerThreadId: input.providerThread.id, status: "running" },
          });
        });
      return {
        providerSessionId: open.providerSessionId,
        events: Stream.fromEffectRepeat(Queue.take(events)),
        ensureThread: (input: any) =>
          Effect.sync(() => {
            self.threads += 1;
            self.policy = input.runtimePolicy;
            return {
              id: `pt-${self.threads}`,
              appThreadId: input.threadId,
              providerSessionId: open.providerSessionId,
              nativeThreadRef: { nativeId: `native-${self.threads}` },
              status: "idle",
              pendingBackgroundTasks: [],
            };
          }),
        resumeThread: (input: any) =>
          Effect.suspend(() => {
            self.resumes += 1;
            return self.failResume
              ? Effect.fail(new Error("no such conversation"))
              : Effect.succeed({ ...input.providerThread, providerSessionId: open.providerSessionId });
          }),
        getModelContextWindow: () => self.contextWindow,
        startTurn,
        ...(self.canCompact ? { compactThread: startTurn } : {}),
        ...(self.prepare
          ? {
              prepareCompaction: () => {
                self.prepared += 1;
                return Effect.tryPromise(() => self.prepare!());
              },
              ...(self.noApply
                ? {}
                : {
                    applyPreparedCompaction: ({ providerThread }: any) =>
                      Effect.sync(() => {
                        if (self.refuseCopy) return null;
                        self.applied += 1;
                        return { ...providerThread, nativeThreadRef: { nativeId: `copy-${self.applied}` } };
                      }),
                  }),
              discardPreparedCompaction: () => Effect.sync(() => void (self.discarded += 1)),
              compactionThreshold: () => Effect.sync(() => self.compactionPoint),
            }
          : {}),
        steerTurn: (input: any) => Effect.sync(() => void self.steers.push(input.message.text)),
        ...(self.stopTask ? { stopTask: ({ taskId }: any) => Effect.sync(() => self.stopTask!(taskId)) } : {}),
        interruptTurn: () =>
          Effect.promise(async () => {
            self.interrupts += 1;
            await self.stopping;
          }),
        respondToRuntimeRequest: (input: any) => Effect.sync(() => void self.responses.push(input)),
        unloadThread: () => Effect.promise(() => new Promise<void>((done) => void self.unloads.push(done))),
        rollbackThread: (input: any) =>
          Effect.sync(() => {
            self.rollbacks.push(input.target.providerTurn?.id ?? input.target.type);
            return { providerThread: input.providerThread, messages: [], runtimeRequests: [] };
          }),
        forkThread: (input: any) =>
          Effect.sync(() => {
            self.forks.push(input.providerTurnId ?? "head");
            return { nativeThreadRef: { nativeId: "forked" } };
          }),
      };
    });
  }
}

export async function until(what: string, condition: () => boolean, timeoutMs = 3_000): Promise<void> {
  const deadline = Date.now() + timeoutMs;
  while (!condition()) {
    if (Date.now() > deadline) throw new Error(`Timed out waiting for ${what}`);
    await new Promise((r) => setTimeout(r, 2));
  }
}

export interface BridgeEvent {
  readonly event: string;
  readonly sessionId: string | null;
  readonly payload: any;
  readonly targetClientId?: string;
}

/** A bridge over fake harnesses, in throwaway directories. */
export class BridgeFixture {
  readonly bridge: Bridge;
  readonly events: Array<BridgeEvent> = [];
  readonly root = NodeFS.mkdtempSync(NodePath.join(NodeOS.tmpdir(), "eixo-bridge-test-"));

  static withOptions(
    opts: { readonly inspectCursorCompaction?: CursorCompactionInspector },
    ...harnesses: Array<FakeHarness>
  ): BridgeFixture {
    return new BridgeFixture(opts, ...harnesses);
  }

  constructor(...args: Array<FakeHarness | { readonly inspectCursorCompaction?: CursorCompactionInspector }>) {
    const first = args[0];
    const hasOpts = first !== undefined && !(first instanceof FakeHarness);
    const opts = hasOpts
      ? (first as { readonly inspectCursorCompaction?: CursorCompactionInspector })
      : undefined;
    const harnesses = (hasOpts ? args.slice(1) : args) as Array<FakeHarness>;
    const dir = (name: string) => {
      const path = NodePath.join(this.root, name);
      NodeFS.mkdirSync(path, { recursive: true });
      return path;
    };
    const paths = {
      dataDir: this.root,
      runtimeDir: dir("runtime"),
      sessionsDir: dir("sessions"),
      logsDir: dir("logs"),
      configDir: dir("config"),
      cacheDir: dir("cache"),
      compileCacheDir: dir("compile-cache"),
      skillsDir: dir("skills"),
      socketPath: NodePath.join(this.root, "sock"),
    };
    this.bridge = new Bridge(
      paths,
      "/dev/null",
      (event, sessionId, payload, targetClientId) =>
        void this.events.push({ event, sessionId, payload, ...(targetClientId ? { targetClientId } : {}) }),
      harnesses.map((h) => h.driver()),
      opts,
    );
  }

  of(event: string): Array<any> {
    return this.events.filter((e) => e.event === event).map((e) => e.payload);
  }

  /** Runs one prompt to its end. */
  async turn(
    harness: FakeHarness,
    sessionId: string,
    text: string,
    opts: { uiTurn?: number; usage?: unknown; expectedMode?: string } = {},
  ) {
    const done = this.of("turn.completed").length;
    await this.bridge.startTurn({
      sessionId,
      text,
      ...(opts.uiTurn ? { uiTurn: opts.uiTurn } : {}),
      ...(opts.expectedMode !== undefined ? { expectedMode: opts.expectedMode } : {}),
    });
    await harness.runtime.finish("completed", opts.usage ? { tokenUsage: opts.usage } : {});
    await until("turn.completed", () => this.of("turn.completed").length > done);
  }

  async dispose(): Promise<void> {
    await this.bridge.dispose();
    NodeFS.rmSync(this.root, { recursive: true, force: true });
  }
}
