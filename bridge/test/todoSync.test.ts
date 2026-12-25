import assert from "node:assert/strict";
import test from "node:test";

import {
  type TodoStepSnapshot,
  buildTaskListSyncNote,
  hasUnfinishedTodoSteps,
  pauseActiveTodoSteps,
  shouldAutoClearCompletedTodosOnUserTurn,
  todosEqual,
} from "../src/todoSync.ts";

test("pauseActiveTodoSteps pauses in_progress/running steps while preserving others", () => {
  const steps: ReadonlyArray<TodoStepSnapshot> = [
    { id: "1", text: "Done step", status: "completed" },
    { id: "2", text: "Active step", status: "in_progress" },
    { id: "3", text: "Running step", status: "running" },
    { id: "4", text: "Waiting step", status: "pending" },
  ];
  const paused = pauseActiveTodoSteps(steps);
  assert.deepEqual(
    paused.map((s) => s.status),
    ["completed", "paused", "paused", "pending"],
  );
  assert.equal(hasUnfinishedTodoSteps(paused), true);
});

test("buildTaskListSyncNote emits targeted notes for steer and post-interrupt follow-ups, and null when all done", () => {
  const active: ReadonlyArray<TodoStepSnapshot> = [
    { text: "Step 1", status: "completed" },
    { text: "Step 2", status: "in_progress" },
    { text: "Step 3", status: "pending" },
  ];
  const steerNote = buildTaskListSyncNote(active, "steer");
  assert.ok(steerNote?.includes("1/3 done"));
  assert.ok(steerNote?.includes("steer"));

  const interruptNote = buildTaskListSyncNote(pauseActiveTodoSteps(active), "resume_after_interrupt");
  assert.ok(interruptNote?.includes("interrupted"));
  assert.ok(interruptNote?.includes("1/3 done"));

  const allDone: ReadonlyArray<TodoStepSnapshot> = [
    { text: "Step 1", status: "completed" },
    { text: "Step 2", status: "skipped" },
  ];
  assert.equal(hasUnfinishedTodoSteps(allDone), false);
  assert.equal(buildTaskListSyncNote(allDone, "steer"), null);
  assert.equal(buildTaskListSyncNote(allDone, "resume_after_interrupt"), null);
  assert.equal(buildTaskListSyncNote([], "resume_incomplete"), null);
});

test("todosEqual deduplicates identical step snapshots and detects status or text changes", () => {
  const a: ReadonlyArray<TodoStepSnapshot> = [
    { id: "1", text: "Step A", status: "completed" },
    { id: "2", text: "Step B", status: "in_progress" },
  ];
  const same: ReadonlyArray<TodoStepSnapshot> = [
    { id: "1", text: "Step A", status: "completed" },
    { id: "2", text: "Step B", status: "in_progress" },
  ];
  const changed: ReadonlyArray<TodoStepSnapshot> = [
    { id: "1", text: "Step A", status: "completed" },
    { id: "2", text: "Step B", status: "completed" },
  ];
  assert.equal(todosEqual(a, same), true);
  assert.equal(todosEqual(a, changed), false);
  assert.equal(todosEqual(a, []), false);
});

test("shouldAutoClearCompletedTodosOnUserTurn clears completed lists but preserves unfinished ones", () => {
  assert.equal(shouldAutoClearCompletedTodosOnUserTurn([]), false);
  assert.equal(
    shouldAutoClearCompletedTodosOnUserTurn([
      { text: "Step 1", status: "completed" },
      { text: "Step 2", status: "skipped" },
    ]),
    true,
  );
  assert.equal(
    shouldAutoClearCompletedTodosOnUserTurn([
      { text: "Step 1", status: "completed" },
      { text: "Step 2", status: "paused" },
    ]),
    false,
  );
});
