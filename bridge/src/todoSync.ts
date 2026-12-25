// Todo snapshots carried across turns, and the note that re-syncs the agent with them.

export interface TodoStepSnapshot {
  readonly id?: string | undefined;
  readonly text: string;
  readonly status: string;
}

export type TodoSyncHintReason = "steer" | "resume_after_interrupt" | "resume_incomplete";

const TERMINAL_TODO_STATUSES = new Set(["completed", "done", "skipped", "cancelled"]);

export function pauseActiveTodoSteps(steps: ReadonlyArray<TodoStepSnapshot>): ReadonlyArray<TodoStepSnapshot> {
  if (steps.length === 0) return steps;
  let changed = false;
  const next = steps.map((s) => {
    if (s.status === "in_progress" || s.status === "running") {
      changed = true;
      return { ...s, status: "paused" };
    }
    return s;
  });
  return changed ? next : steps;
}

export function hasUnfinishedTodoSteps(steps: ReadonlyArray<TodoStepSnapshot>): boolean {
  return steps.some((s) => !TERMINAL_TODO_STATUSES.has(s.status));
}

export function shouldAutoClearCompletedTodosOnUserTurn(steps: ReadonlyArray<TodoStepSnapshot>): boolean {
  return steps.length > 0 && !hasUnfinishedTodoSteps(steps);
}

export function todosEqual(
  a: ReadonlyArray<TodoStepSnapshot>,
  b: ReadonlyArray<TodoStepSnapshot>,
): boolean {
  if (a.length !== b.length) return false;
  for (let i = 0; i < a.length; i += 1) {
    const left = a[i];
    const right = b[i];
    if (!left || !right) return false;
    if (left.id !== right.id || left.text !== right.text || left.status !== right.status) {
      return false;
    }
  }
  return true;
}

export function buildTaskListSyncNote(
  steps: ReadonlyArray<TodoStepSnapshot>,
  reason: TodoSyncHintReason,
): string | null {
  if (!hasUnfinishedTodoSteps(steps)) return null;
  const done = steps.filter((s) => s.status === "completed" || s.status === "done").length;
  const total = steps.length;
  if (reason === "steer") {
    return `[Task list note: The UI is still showing your current task list (${done}/${total} done). If this steer changes the plan, scope, or active step, update the task list accordingly (or mark obsolete items skipped/cancelled or clear it).]`;
  }
  if (reason === "resume_after_interrupt") {
    return `[Task list note: The previous turn was interrupted with an unfinished task list still shown in the UI (${done}/${total} done; any active step was paused). Update the task list to reflect what you do next — resume it, revise the steps, or mark/clear items if the user pivoted to a different task.]`;
  }
  return `[Task list note: An unfinished task list from the previous turn is still shown in the UI (${done}/${total} done; any active step was paused). Update the task list if you continue, change the plan, or pivot to a different task.]`;
}
