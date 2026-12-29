// Harnesses that answer from a script: no process, no network, no model. The bridge takes them for the real ones,
// so what the video shows is what eixo does with a harness that says these things. What they say is in
// `../story/harnesses.ts`; here is only how it is said to the bridge.
import { execFileSync } from "node:child_process";
import * as NodeFS from "node:fs";
import * as NodeOS from "node:os";
import * as NodePath from "node:path";

import * as McpProviderSessions from "@t3tools/provider-core/server/McpProviderSessions";
import * as Effect from "effect/Effect";
import * as Queue from "effect/Queue";
import * as Stream from "effect/Stream";

import { HARNESSES, type Harness, type Step, type Turn } from "../story/harnesses.ts";

const pause = (ms: number) => new Promise<void>((done) => setTimeout(done, ms));

/** The folder of the recording: its gates, and the files that agents "make". */
const ROOT = process.env.EIXO_VIDEO_ROOT ?? "";

class Stopped extends Error {}

/** What `diff -u` says about a change, from the first hunk on. */
function unifiedDiff(before: string, after: string): string {
  const dir = NodeFS.mkdtempSync(NodePath.join(NodeOS.tmpdir(), "eixo-video-diff-"));
  try {
    NodeFS.writeFileSync(NodePath.join(dir, "a"), before);
    NodeFS.writeFileSync(NodePath.join(dir, "b"), after);
    let out = "";
    try {
      out = execFileSync("diff", ["-u", "a", "b"], { cwd: dir, encoding: "utf8" });
    } catch (error: any) {
      // `diff` ends with 1 when the files differ.
      out = String(error.stdout ?? "");
    }
    return out.slice(Math.max(0, out.indexOf("@@")));
  } finally {
    NodeFS.rmSync(dir, { recursive: true, force: true });
  }
}

function driver(harness: Harness): any {
  let turns = 0;
  let items = 0;
  const now = () => new Date().toISOString();
  const inHours = (hours: number) => new Date(Date.now() + hours * 3_600_000).toISOString();
  const snapshot = () => ({
    driver: harness.kind,
    installed: true,
    status: "ready",
    auth: { status: "authenticated" },
    models: harness.models.map((model, at) => ({
      slug: model.slug,
      name: model.name,
      isCustom: false,
      isDefault: at === 0,
      capabilities: {
        optionDescriptors: [
          {
            id: "effort",
            label: "Effort",
            type: "select",
            role: "reasoning",
            currentValue: "high",
            options: [
              { id: "low", label: "Low" },
              { id: "medium", label: "Medium" },
              { id: "high", label: "High", isDefault: true },
            ],
          },
        ],
      },
    })),
    slashCommands: [],
    checkedAt: now(),
    // Without limits of its own the bridge would ask the provider for them.
    usageLimits: {
      checkedAt: now(),
      windows: [
        { id: "five_hour", kind: "session", label: "Session", usedPercent: harness.quota[0], resetsAt: inHours(3) },
        { id: "seven_day", kind: "weekly", label: "Weekly", usedPercent: harness.quota[1], resetsAt: inHours(90) },
      ],
    },
  });

  let readMcp: (threadId: string) => Promise<any> = async () => undefined;

  const openSession = (open: any) =>
    Effect.gen(function* () {
      const events: any = yield* Queue.unbounded<any, any>();
      const emit = (event: Record<string, unknown>) => Effect.runPromise(Queue.offer(events, event)).then(() => {});
      let active: { id: string; input: any; stopped: boolean } | null = null;
      const answers = new Map<string, (decision: any) => void>();
      /** What the user said into the running turn, and who waits for it. */
      const steers: Array<string> = [];
      let steerWaiter: ((text: string) => void) | null = null;
      let nativeId = "";

      const finish = async (status: "completed" | "failed" | "interrupted", failure: unknown = null) => {
        if (!active) return;
        const { id, input } = active;
        active = null;
        const providerThreadId = input.providerThread.id;
        await emit({ type: "provider_turn.updated", threadId: input.threadId, providerTurn: { id, providerThreadId, status } });
        await emit({ type: "turn.terminal", providerThreadId, providerTurnId: id, status, failure });
      };

      const startTurn = (input: any) =>
        Effect.gen(function* () {
          turns += 1;
          const id = `${harness.kind}-turn-${turns}`;
          const mine = { id, input, stopped: false };
          active = mine;
          const threadId = input.threadId;
          const providerThreadId = input.providerThread.id;
          yield* Queue.offer(events, {
            type: "provider_turn.updated",
            threadId,
            providerTurn: { id, providerThreadId, status: "running" },
          });

          const alive = () => {
            if (mine.stopped) throw new Stopped();
          };
          const sleep = async (ms: number) => {
            await pause(ms);
            alive();
          };
          const item = (fields: Record<string, unknown>) =>
            emit({ type: "turn_item.updated", turnItem: { threadId, providerThreadId, providerTurnId: id, ...fields } });
          const next = (prefix: string) => `${harness.kind}-${prefix}-${(items += 1)}`;
          const cwd: string = input.runtimePolicy?.cwd ?? process.cwd();
          const inProject = (file: string) => NodePath.resolve(cwd, file);

          /** Text that comes word by word. The bridge wants all of it each time, not the new part. */
          const stream = async (type: string, text: string, wordsPerSecond: number) => {
            const itemId = next(type);
            const words = text.split(/(?<=\s)/u);
            let said = "";
            for (const word of words) {
              said += word;
              await item({ id: itemId, type, status: "running", text: said });
              await sleep(1000 / wordsPerSecond);
            }
            await item({ id: itemId, type, status: "completed", text });
          };

          const turn: Turn = {
            prompt: String(input.message.text),
            cwd,
            sleep,
            async steered() {
              const text = steers.shift() ?? (await new Promise<string>((resolve) => (steerWaiter = resolve)));
              alive();
              return text;
            },
            async gate(name) {
              const file = NodePath.join(ROOT, "gates", name);
              while (!NodeFS.existsSync(file)) await sleep(40);
            },
            async place(file, source, { ms = 300 } = {}) {
              const itemId = next("file");
              await item({ id: itemId, type: "file_change", status: "running", fileName: file, operation: "create" });
              await sleep(ms);
              NodeFS.mkdirSync(NodePath.dirname(inProject(file)), { recursive: true });
              NodeFS.copyFileSync(NodePath.join(ROOT, "assets", source), inProject(file));
              await item({ id: itemId, type: "file_change", status: "completed", fileName: file, operation: "create" });
            },
            say: (text, { wps = 38 } = {}) => stream("assistant_message", text, wps),
            think: (text, { wps = 60 } = {}) => stream("reasoning", text, wps),
            async run(command, output = "", { exitCode = 0, ms = 500 } = {}) {
              const itemId = next("cmd");
              await item({ id: itemId, type: "command_execution", status: "running", input: command });
              const lines = output.split(/(?<=\n)/u);
              for (const line of lines) {
                await emit({ type: "command_output.delta", threadId, itemId, chunk: line });
                await sleep(ms / Math.max(1, lines.length));
              }
              await item({
                id: itemId,
                type: "command_execution",
                status: exitCode === 0 ? "completed" : "failed",
                input: command,
                output,
                exitCode,
              });
            },
            async used(toolName, input, output = "", { ms = 300 } = {}) {
              const itemId = next("tool");
              await item({ id: itemId, type: "dynamic_tool", status: "running", toolName, input });
              await sleep(ms);
              await item({ id: itemId, type: "dynamic_tool", status: "completed", toolName, input, output });
            },
            async write(file, content, { ms = 250, at } = {}) {
              const path = at ?? inProject(file);
              const before = NodeFS.existsSync(path) ? NodeFS.readFileSync(path, "utf8") : null;
              const after = typeof content === "function" ? content(before ?? "") : content;
              const itemId = next("file");
              const operation = before === null ? "create" : "edit";
              await item({ id: itemId, type: "file_change", status: "running", fileName: file, operation });
              await sleep(ms);
              NodeFS.mkdirSync(NodePath.dirname(path), { recursive: true });
              NodeFS.writeFileSync(path, after);
              await item({
                id: itemId,
                type: "file_change",
                status: "completed",
                fileName: file,
                operation,
                diffStr: unifiedDiff(before ?? "", after),
              });
            },
            async todos(steps: ReadonlyArray<Step>) {
              await item({
                id: `${harness.kind}-todos`,
                type: "todo_list",
                status: "running",
                planId: `${harness.kind}-plan`,
                steps: steps.map((step, at) => ({ id: String(at + 1), text: step.text, status: step.status })),
              });
            },
            async ask(command, reason) {
              const requestId = next("request");
              const request = { id: requestId, providerTurnId: id, kind: "command" };
              const answered = new Promise<any>((resolve) => answers.set(requestId, resolve));
              await emit({ type: "runtime_request.updated", runtimeRequest: { ...request, status: "pending" } });
              await item({
                id: `item-${requestId}`,
                type: "approval_request",
                status: "waiting",
                requestId,
                requestKind: "command",
                prompt: command,
                reason,
              });
              const decision = await answered;
              alive();
              await emit({ type: "runtime_request.updated", runtimeRequest: { ...request, status: "resolved" } });
              return String(decision?.decision ?? "decline").startsWith("accept");
            },
            async usage(usedTokens, { threshold = harness.compactAt, output = 2_000 } = {}) {
              await emit({
                type: "provider_turn.updated",
                threadId,
                providerTurn: {
                  id,
                  providerThreadId,
                  status: "running",
                  tokenUsage: {
                    usedTokens,
                    maxTokens: harness.contextWindow,
                    inputTokens: Math.max(0, usedTokens - output),
                    cachedInputTokens: Math.round(usedTokens * 0.8),
                    outputTokens: output,
                    autoCompactThreshold: threshold,
                    updatedAt: now(),
                  },
                },
              });
            },
            async compact(before, after, { ms = 1400 } = {}) {
              const itemId = next("compaction");
              await item({ id: itemId, type: "compaction", status: "running" });
              await sleep(ms);
              await turn.usage(after);
              await item({
                id: itemId,
                type: "compaction",
                status: "completed",
                beforeTokenCount: before,
                afterTokenCount: after,
              });
            },
            async subagent(title, prompt, work) {
              const subagentId = next("subagent");
              const childThreadId = `${subagentId}-thread`;
              const about = { id: subagentId, threadId, childThreadId, title, prompt, model: harness.models[0]!.slug };
              await emit({ type: "subagent.updated", threadId, subagent: { ...about, status: "running" } });
              const child = (fields: Record<string, unknown>) =>
                emit({ type: "turn_item.updated", turnItem: { threadId: childThreadId, ...fields } });
              const result = await work({
                sleep,
                async run(command, output = "", { ms = 400 } = {}) {
                  const itemId = next("subcmd");
                  await child({ id: itemId, type: "command_execution", status: "running", input: command });
                  await sleep(ms);
                  await child({ id: itemId, type: "command_execution", status: "completed", input: command, output, exitCode: 0 });
                },
                async say(text) {
                  await child({ id: next("subtext"), type: "assistant_message", status: "completed", text });
                },
              });
              await emit({ type: "subagent.updated", threadId, subagent: { ...about, status: "completed", result } });
            },
            async tool(name, args, { show = true } = {}) {
              if (name === "run_with_secret" && !NodeFS.existsSync(NodePath.join(process.env.EIXO_VIDEO_BIN ?? "/nowhere", "sudo"))) {
                throw new Error("the video has no stand-in for sudo, so it asks for no password");
              }
              const mcp = await readMcp(threadId);
              if (!mcp) throw new Error(`${harness.kind}: the session has no tools of eixo, so no ${name}`);
              const itemId = next("tool");
              const toolName = `mcp__t3-code__${name}`;
              if (show) await item({ id: itemId, type: "dynamic_tool", status: "running", toolName, input: args });
              const response = await fetch(mcp.endpoint, {
                method: "POST",
                headers: { "Content-Type": "application/json", Authorization: mcp.authorizationHeader },
                body: JSON.stringify({ jsonrpc: "2.0", id: 1, method: "tools/call", params: { name, arguments: args } }),
              });
              const body: any = await response.json();
              alive();
              const text = (body.result?.content ?? []).map((part: any) => part.text ?? "").join("\n");
              if (body.error || body.result?.isError) {
                if (show) await item({ id: itemId, type: "dynamic_tool", status: "failed", toolName, input: args, output: text });
                throw new Error(`${name}: ${body.error?.message ?? text}`);
              }
              if (show) await item({ id: itemId, type: "dynamic_tool", status: "completed", toolName, input: args, output: text });
              return text;
            },
          };

          void harness
            .answer(turn)
            .then(() => (active === mine ? finish("completed") : undefined))
            .catch(async (error) => {
              if (error instanceof Stopped || mine.stopped) return;
              console.error(`[video] ${harness.kind}: ${error?.stack ?? error}`);
              if (active === mine) {
                await finish("failed", { class: "provider_error", message: String(error?.message ?? error), code: null, retryable: false });
              }
            });
        });

      return {
        providerSessionId: open.providerSessionId,
        events: Stream.fromEffectRepeat(Queue.take(events)),
        ensureThread: (input: any) =>
          Effect.sync(() => {
            nativeId ||= `${harness.kind}-${String(input.threadId).replace(/^thread:/u, "")}`;
            return {
              id: `provider-${nativeId}`,
              appThreadId: input.threadId,
              providerSessionId: open.providerSessionId,
              nativeThreadRef: { nativeId },
              status: "idle",
              pendingBackgroundTasks: [],
            };
          }),
        resumeThread: (input: any) =>
          Effect.succeed({ ...input.providerThread, providerSessionId: open.providerSessionId }),
        getModelContextWindow: () => harness.contextWindow,
        startTurn,
        steerTurn: (input: any) =>
          Effect.promise(async () => {
            const text = String(input.message.text);
            if (steerWaiter) steerWaiter(text);
            else steers.push(text);
            steerWaiter = null;
            await emit({ type: "steer.updated", threadId: input.threadId, messageId: input.message.messageId, status: "completed" });
          }),
        interruptTurn: () =>
          Effect.promise(async () => {
            if (active) active.stopped = true;
            for (const answer of answers.values()) answer({ decision: "cancel" });
            answers.clear();
            await finish("interrupted");
          }),
        respondToRuntimeRequest: (input: any) =>
          Effect.sync(() => {
            answers.get(input.requestId)?.(input);
            answers.delete(input.requestId);
          }),
        unloadThread: () => Effect.void,
        rollbackThread: (input: any) =>
          Effect.succeed({ providerThread: input.providerThread, messages: [], runtimeRequests: [] }),
        forkThread: () => Effect.succeed({ nativeThreadRef: { nativeId: `${harness.kind}-fork-${Date.now()}` } }),
      };
    });

  return {
    driverKind: harness.kind,
    metadata: { displayName: harness.name },
    defaultConfig: () => ({}),
    create: (input: any) =>
      Effect.gen(function* () {
        const mcpSessions: any = yield* McpProviderSessions.McpProviderSessions;
        readMcp = (threadId) => Effect.runPromise(mcpSessions.read(threadId));
        return {
          instanceId: input.instanceId,
          driverKind: harness.kind,
          displayName: harness.name,
          auth: {
            subscribe: () => Stream.never,
            logout: (stop: Effect.Effect<void>) => stop.pipe(Effect.as({ phase: "idle" })),
          },
          snapshot: {
            isAwaitingFirstCheck: Effect.succeed(false),
            refresh: Effect.void,
            getSnapshot: Effect.sync(snapshot),
          },
          textGeneration: { generateThreadTitle: () => Effect.succeed({ title: harness.title }) },
          orchestrationAdapter: {
            getCapabilities: () =>
              Effect.succeed({
                sessions: { supportsMultipleProviderThreadsPerSession: false },
                turns: { supportsNativeResume: true },
              }),
            openSession,
          },
        };
      }),
  };
}

export const BUILT_IN_DRIVERS = HARNESSES.map(driver);
