// Finds and ends commands that agy runs in the background. It offers no way to do that from outside.
import * as NodeFS from "node:fs";
import { setTimeout as sleep } from "node:timers/promises";

export interface CommandProcess {
  readonly pid: number;
  /** In clock ticks since boot. With the pid it names one process, also after the pid is used again. */
  readonly startedAt: string;
}

interface ProcessStat extends CommandProcess {
  readonly state: string;
  readonly parent: number;
  readonly group: number;
}

function statOf(pid: number): ProcessStat | null {
  try {
    const fields = NodeFS.readFileSync(`/proc/${pid}/stat`, "utf8").split(") ").at(-1)!.split(" ");
    return { pid, state: fields[0]!, parent: Number(fields[1]), group: Number(fields[2]), startedAt: fields[19]! };
  } catch {
    return null;
  }
}

/** agy tells each command which tool call it belongs to. Whatever the command starts inherits that. */
function belongsToCall(pid: number, conversationId: string, callId: string): boolean {
  try {
    const environ = NodeFS.readFileSync(`/proc/${pid}/environ`, "utf8");
    if (!environ.includes(callId)) return false;
    const entry = environ.split("\0").find((line) => line.startsWith("ANTIGRAVITY_SOURCE_METADATA="));
    const tool = JSON.parse(entry?.slice(entry.indexOf("=") + 1) ?? "null")?.tool;
    return tool?.conversationId === conversationId && tool.toolCall?.id === callId;
  } catch {
    return false;
  }
}

function runsUnder(pid: number, ancestor: number): boolean {
  let at = statOf(pid)?.parent ?? 0;
  for (let depth = 0; at > 1 && depth < 32; depth += 1) {
    if (at === ancestor) return true;
    at = statOf(at)?.parent ?? 0;
  }
  return false;
}

/**
 * The shell that agy started for this tool call: under our own daemon, and the head of its process group.
 * Null when that cannot be told for sure, as on macOS, which does not show the environment of a shell.
 */
export function findAgyCommand(conversationId: string, callId: string): CommandProcess | null {
  if (process.platform !== "linux" || !conversationId || !callId) return null;
  const members = new Map<number, ProcessStat>();
  for (const name of NodeFS.readdirSync("/proc")) {
    const pid = Number(name);
    if (!Number.isInteger(pid) || !belongsToCall(pid, conversationId, callId)) continue;
    const stat = statOf(pid);
    if (stat) members.set(pid, stat);
  }
  const heads = [...members.values()].filter(
    ({ pid, parent, group }) => group === pid && !members.has(parent) && runsUnder(pid, process.pid),
  );
  return heads.length === 1 ? { pid: heads[0]!.pid, startedAt: heads[0]!.startedAt } : null;
}

export function isRunning({ pid, startedAt }: CommandProcess): boolean {
  const stat = statOf(pid);
  return stat !== null && stat.startedAt === startedAt && stat.state !== "Z";
}

/** Ends the command with its process group, by force if it takes longer than `graceMs`. False if something is left. */
export async function endCommand(command: CommandProcess, graceMs = 3_000): Promise<boolean> {
  if (!isRunning(command)) return true;
  const signal = (name: NodeJS.Signals | 0): boolean => {
    try {
      return process.kill(-command.pid, name);
    } catch (err) {
      return (err as NodeJS.ErrnoException).code !== "ESRCH";
    }
  };
  // As long as the group has a member, its number is not given to another one.
  const isGone = async (withinMs: number): Promise<boolean> => {
    for (const until = Date.now() + withinMs; Date.now() < until; await sleep(50)) if (!signal(0)) return true;
    return false;
  };
  signal("SIGTERM");
  if (await isGone(graceMs)) return true;
  signal("SIGKILL");
  return isGone(1_000);
}
