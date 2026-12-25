// Commands that agy leaves running in the background: a scripted driver, but real files and processes.
import assert from "node:assert/strict";
import { spawn, type ChildProcess } from "node:child_process";
import * as NodeFS from "node:fs";
import * as NodePath from "node:path";
import test, { type TestContext } from "node:test";

import { endCommand, findAgyCommand, isRunning } from "../src/agyCommands.ts";
import { BridgeFixture, FakeHarness, until } from "./fakeDriver.ts";

const CONVERSATION = "native-1";
const onLinux = { skip: process.platform === "linux" ? false : "needs /proc" };

/** Starts a command as agy does: with a process group of its own, and told which tool call it is. */
function agyRuns(t: TestContext, command: string, callId: string, conversationId = CONVERSATION): ChildProcess {
  const child = spawn("bash", ["-c", command], {
    detached: true,
    stdio: "ignore",
    env: {
      PATH: process.env.PATH,
      ANTIGRAVITY_SOURCE_METADATA: JSON.stringify({ tool: { conversationId, toolCall: { id: callId } } }),
    },
  });
  t.after(() => {
    try {
      process.kill(-child.pid!, "SIGKILL");
    } catch {}
  });
  return child;
}

test("a command of agy is found by its tool call, and ended with all it started", onLinux, async (t) => {
  const child = agyRuns(t, "sleep 60 & sleep 60; true", "call_1");
  const other = agyRuns(t, "sleep 60; true", "call_10");
  await until("the command", () => findAgyCommand(CONVERSATION, "call_1") !== null);
  assert.equal(findAgyCommand("another", "call_1"), null);
  assert.equal(findAgyCommand(CONVERSATION, "call_2"), null);
  const command = findAgyCommand(CONVERSATION, "call_1")!;
  assert.equal(command.pid, child.pid, "the shell, not what it started");

  assert.equal(await endCommand({ ...command, startedAt: "1" }), true);
  assert.equal(isRunning(command), true, "another process with this pid is left alone");
  assert.equal(await endCommand(command), true);
  assert.throws(() => process.kill(-child.pid!, 0), "its group is empty");
  assert.ok(findAgyCommand(CONVERSATION, "call_10")?.pid === other.pid, "the other command goes on");
});

test("a command that ignores SIGTERM is ended by force", onLinux, async (t) => {
  agyRuns(t, "trap '' TERM; while true; do sleep 0.05; done", "call_1");
  await until("the command", () => findAgyCommand(CONVERSATION, "call_1") !== null);
  await new Promise((r) => setTimeout(r, 100));
  assert.equal(await endCommand(findAgyCommand(CONVERSATION, "call_1")!, 200), true);
});

test("a command that two process groups could be is not guessed", onLinux, async (t) => {
  agyRuns(t, "sleep 60; true", "call_1");
  await until("the command", () => findAgyCommand(CONVERSATION, "call_1") !== null);
  agyRuns(t, "sleep 60; true", "call_1");
  await until("the doubt", () => findAgyCommand(CONVERSATION, "call_1") === null);
});

async function setup(t: TestContext) {
  const harness = new FakeHarness("antigravity");
  const fx = new BridgeFixture(harness);
  t.after(() => fx.dispose());
  const { sessionId } = await fx.bridge.createSession({ driver: "antigravity", cwd: "/tmp", headless: true });
  const notes = NodePath.join(
    fx.root,
    ...["runtime", "userdata", "providers", "antigravity", "hash", "antigravity-acp"],
    ...["brain", CONVERSATION, ".system_generated"],
  );
  NodeFS.mkdirSync(NodePath.join(notes, "tasks"), { recursive: true });
  NodeFS.mkdirSync(NodePath.join(notes, "logs"), { recursive: true });
  const note = (step: Record<string, unknown>) =>
    NodeFS.appendFileSync(NodePath.join(notes, "logs", "transcript.jsonl"), `${JSON.stringify(step)}\n`);
  const item = (callId: string, input: string, status: string, exitCode?: number) =>
    harness.runtime.emit({
      type: "turn_item.updated",
      turnItem: {
        ...{ id: `item-${callId}`, threadId: `thread:${sessionId}`, type: "command_execution", input, status },
        nativeItemRef: { driver: "antigravity", nativeId: callId, strength: "strong" },
        ...(exitCode === undefined ? {} : { exitCode }),
      },
    });
  /** A turn that starts the command as a daemon. Upstream closes its item with the turn. */
  const leaveRunning = async (callId: string, input: string, taskName: string) => {
    const done = fx.of("turn.completed").length;
    await fx.bridge.startTurn({ sessionId, text: "start it" });
    await until("the turn", () => harness.runtime.active !== null);
    await item(callId, input, "running");
    const content = `Tool is running as a background task with task id: ${CONVERSATION}/${taskName}\nTask Description: ${input}`;
    note({ type: "GENERIC", status: "RUNNING", content });
    const log = NodePath.join(notes, "tasks", `${taskName}.log`);
    NodeFS.writeFileSync(log, "tick\n");
    await item(callId, input, "completed");
    await harness.runtime.finish();
    await until("the end of the turn", () => fx.of("turn.completed").length > done);
    return log;
  };
  const tasks = () => fx.of("background_tasks.updated").at(-1)?.tasks.map((task: any) => task.taskId) ?? [];
  return { harness, fx, bridge: fx.bridge, sessionId, note, item, leaveRunning, tasks };
}

test("a daemon of agy stays in the list after its turn, until its exit code comes", async (t) => {
  const { fx, bridge, item, leaveRunning, tasks } = await setup(t);
  const log = await leaveRunning("call_1", "npm run dev", "task-2");
  assert.deepEqual(tasks(), ["call_1"]);
  assert.equal(fx.of("turn.completed").at(-1).backgroundTasks[0].logPath, log);
  assert.equal(bridge.hasActiveWork, true, "no reload and no sleep while it runs");
  await item("call_1", "npm run dev", "completed", 0);
  await until("its end", () => tasks().length === 0);
  assert.equal(bridge.hasActiveWork, false);
});

test("the end of a daemon that only agy's own notes tell is seen, too", async (t) => {
  const { note, leaveRunning, tasks } = await setup(t);
  await leaveRunning("call_1", "npm run dev", "task-2");
  assert.deepEqual(tasks(), ["call_1"]);
  note({ type: "GENERIC", status: "DONE", content: `Task "${CONVERSATION}/task-2" cancelled.` });
  await until("its end", () => tasks().length === 0, 5_000);
});

test("stopping one command of agy ends that one, and no turn hangs on it", onLinux, async (t) => {
  const { harness, fx, bridge, sessionId, item, leaveRunning, tasks } = await setup(t);
  const [first, second] = ["sleep 61; true", "sleep 62; true"];
  const child = agyRuns(t, first, "call_1");
  const other = agyRuns(t, second, "call_2");
  await leaveRunning("call_1", first, "task-2");
  await leaveRunning("call_2", second, "task-5");
  assert.deepEqual(tasks(), ["call_1", "call_2"]);

  assert.deepEqual(await bridge.stopBackgroundTask({ sessionId, taskId: "call_1" }), { ok: true, method: "process" });
  assert.deepEqual(tasks(), ["call_2"]);
  assert.throws(() => process.kill(-child.pid!, 0));
  assert.doesNotThrow(() => process.kill(-other.pid!, 0));
  assert.equal(harness.closed, 0, "agy goes on");

  // agy reports the end with a turn in which its model says nothing.
  await harness.offerContinuation({ threadId: `thread:${sessionId}`, providerThreadId: "pt-1", driver: "antigravity", detail: null });
  await until("that turn", () => harness.runtime.active !== null);
  await item("call_1", first, "failed", -1);
  await until("our stop of it", () => harness.interrupts === 1);
  await harness.runtime.finish("interrupted");
  await until("its end", () => fx.of("turn.completed").length === 3);
  assert.equal(fx.of("turn.completed").at(-1).status, "completed");
});

test("a command that cannot be told apart is not stopped along with others, and that is said", async (t) => {
  const { harness, fx, bridge, sessionId, leaveRunning, tasks } = await setup(t);
  await leaveRunning("call_1", "npm run dev", "task-2");
  await leaveRunning("call_2", "npm run api", "task-5");
  const refused = await bridge.stopBackgroundTask({ sessionId, taskId: "call_1" });
  assert.equal(refused.ok, false);
  assert.match(String("error" in refused && refused.error), /cannot stop a single command/);
  assert.deepEqual(tasks(), ["call_1", "call_2"], "the TUI gets them back");
  assert.equal(harness.closed, 0);
  assert.equal(fx.of("session.error").length, 0);
});

test("the only command of an idle agy is stopped with agy, if it cannot be told apart", async (t) => {
  const { harness, bridge, sessionId, leaveRunning, tasks } = await setup(t);
  await leaveRunning("call_1", "npm run dev", "task-2");
  assert.deepEqual(await bridge.stopBackgroundTask({ sessionId, taskId: "call_1" }), { ok: true, method: "release" });
  assert.equal(harness.closed, 1);
  assert.deepEqual(tasks(), []);
});
