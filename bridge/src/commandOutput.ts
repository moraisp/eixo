// The output of running commands as a terminal would show it, sent in frames to the clients that watch.
import {
  EMPTY_TERMINAL_OUTPUT_SCREEN,
  appendTerminalOutputScreen,
  formatTerminalOutput,
  terminalOutputResumeText,
  type TerminalOutputScreenState,
} from "@t3tools/shared/terminalOutput";
import { setBoundedMap } from "./boundedMap.ts";
import type { PushEvent } from "./session.ts";

const MAX_LIVE_COMMANDS = 64;
const MAX_FINISHED_COMMANDS = 16;
const COMMAND_FRAME_INTERVAL_MS = 100;
const COMMAND_MAX_APPEND_CHARS = 16 * 1024;

interface CommandBuffer {
  screen: TerminalOutputScreenState;
  finished: boolean;
}

interface CommandSubscriber {
  readonly clientId: string;
  readonly sessionId: string;
  readonly itemId: string;
  pendingAppend: string;
  needsReplace: boolean;
  lastFrameMs: number;
  timer: ReturnType<typeof setTimeout> | null;
}

const commandKey = (sessionId: string, itemId: string) => `${sessionId}\0${itemId}`;

export class CommandOutput {
  readonly #push: PushEvent;
  readonly #live = new Map<string, CommandBuffer>();
  readonly #finished = new Map<string, CommandBuffer>();
  readonly #subscribers = new Map<string, CommandSubscriber>();

  constructor(push: PushEvent) {
    this.#push = push;
  }

  /** What a command wrote, also shortly after it ended. Null if nothing is known. */
  textOf(sessionId: string, itemId: string): string | null {
    const buf = this.#bufferOf(commandKey(sessionId, itemId));
    if (!buf) return null;
    return buf.finished ? formatTerminalOutput(buf.screen).text : terminalOutputResumeText(buf.screen);
  }

  /** Adds output, or starts over with it, and returns the screen as it is then. */
  append(sessionId: string, itemId: string, chunk: string, replace: boolean): TerminalOutputScreenState {
    const key = commandKey(sessionId, itemId);
    const existing = this.#live.get(key);
    const screen = appendTerminalOutputScreen(
      replace || !existing ? EMPTY_TERMINAL_OUTPUT_SCREEN : existing.screen,
      chunk,
    );
    setBoundedMap(this.#live, key, { screen, finished: false }, MAX_LIVE_COMMANDS);
    for (const sub of this.#subscribers.values()) {
      if (sub.sessionId !== sessionId || sub.itemId !== itemId) continue;
      if (replace) {
        sub.needsReplace = true;
        sub.pendingAppend = "";
      } else if (!sub.needsReplace) {
        sub.pendingAppend += chunk;
        if (sub.pendingAppend.length > COMMAND_MAX_APPEND_CHARS) {
          sub.needsReplace = true;
          sub.pendingAppend = "";
        }
      }
      this.#scheduleFlush(sub, key);
    }
    return screen;
  }

  finish(sessionId: string, itemId: string): void {
    const key = commandKey(sessionId, itemId);
    const buf = this.#live.get(key);
    if (!buf) return;
    this.#live.delete(key);
    buf.finished = true;
    setBoundedMap(this.#finished, key, buf, MAX_FINISHED_COMMANDS);
    for (const sub of this.#subscribers.values()) {
      if (sub.sessionId !== sessionId || sub.itemId !== itemId) continue;
      this.#flush(sub, key, false);
    }
  }

  /** Sends what there is and then all that comes. False if there is nothing yet. */
  subscribe(clientId: string, sessionId: string, itemId: string): boolean {
    this.unsubscribe(clientId, sessionId, itemId);
    const sub: CommandSubscriber = {
      clientId,
      sessionId,
      itemId,
      pendingAppend: "",
      needsReplace: true,
      lastFrameMs: 0,
      timer: null,
    };
    this.#subscribers.set(`${clientId}\0${sessionId}\0${itemId}`, sub);
    const key = commandKey(sessionId, itemId);
    const buf = this.#bufferOf(key);
    if (!buf) return false;
    this.#flush(sub, key, !buf.finished);
    return true;
  }

  unsubscribe(clientId: string, sessionId: string, itemId: string): void {
    this.#drop((sub) => sub.clientId === clientId && sub.sessionId === sessionId && sub.itemId === itemId);
  }

  unsubscribeClient(clientId: string): void {
    this.#drop((sub) => sub.clientId === clientId);
  }

  unsubscribeSession(sessionId: string): void {
    this.#drop((sub) => sub.sessionId === sessionId);
  }

  #drop(which: (sub: CommandSubscriber) => boolean): void {
    for (const [key, sub] of this.#subscribers) {
      if (!which(sub)) continue;
      if (sub.timer) clearTimeout(sub.timer);
      this.#subscribers.delete(key);
    }
  }

  #bufferOf(key: string): CommandBuffer | undefined {
    return this.#live.get(key) ?? this.#finished.get(key);
  }

  #scheduleFlush(sub: CommandSubscriber, key: string): void {
    if (sub.timer) return;
    const elapsed = Date.now() - sub.lastFrameMs;
    const wait = Math.max(0, COMMAND_FRAME_INTERVAL_MS - elapsed);
    sub.timer = setTimeout(() => {
      sub.timer = null;
      this.#flush(sub, key, true);
    }, wait);
    sub.timer.unref();
  }

  #flush(sub: CommandSubscriber, key: string, running: boolean): void {
    sub.lastFrameMs = Date.now();
    const buf = this.#bufferOf(key);
    if (!buf) return;
    if (!running || sub.needsReplace) {
      sub.needsReplace = false;
      sub.pendingAppend = "";
      const out = running ? { text: terminalOutputResumeText(buf.screen), truncated: buf.screen.truncated } : formatTerminalOutput(buf.screen);
      this.#push(
        "command_output.frame",
        sub.sessionId,
        {
          itemId: sub.itemId,
          kind: "replace",
          text: out.text,
          truncated: out.truncated,
          running,
        },
        sub.clientId,
      );
      return;
    }
    if (sub.pendingAppend.length === 0) return;
    const text = sub.pendingAppend;
    sub.pendingAppend = "";
    this.#push(
      "command_output.frame",
      sub.sessionId,
      {
        itemId: sub.itemId,
        kind: "append",
        text,
        truncated: buf.screen.truncated,
        running: true,
      },
      sub.clientId,
    );
  }
}
