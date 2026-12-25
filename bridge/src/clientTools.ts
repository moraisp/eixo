// Tools that the client (the eixo process owning a session) offers to that session's agent.
// The bridge only carries the calls: it does not know what the tools do.
import * as NodeCrypto from "node:crypto";

export interface ClientToolDefinition {
  readonly name: string;
  readonly description: string;
  readonly inputSchema: Record<string, unknown>;
  readonly annotations?: Record<string, unknown>;
  readonly _meta?: Record<string, unknown>;
}

export interface ClientToolResult {
  readonly text: string;
  readonly isError?: boolean;
}

/** The client answers at once by design, so a call this old means that it is stuck. */
const CLIENT_TOOL_TIMEOUT_MS = 60_000;
const MAX_CLIENT_TOOLS = 16;
const TOOL_NAME_RE = /^[A-Za-z][A-Za-z0-9_-]{0,63}$/;

const isRecord = (value: unknown): value is Record<string, unknown> =>
  typeof value === "object" && value !== null && !Array.isArray(value);

/** Checks tools that came over the socket. Bad ones are an error, or the agent would silently miss them. */
export function parseClientTools(value: unknown): ReadonlyArray<ClientToolDefinition> {
  if (value === undefined || value === null) return [];
  if (!Array.isArray(value)) throw new Error("clientTools must be a list");
  if (value.length > MAX_CLIENT_TOOLS) throw new Error(`At most ${MAX_CLIENT_TOOLS} client tools are allowed`);
  const seen = new Set<string>();
  return value.map((tool) => {
    if (!isRecord(tool) || typeof tool.name !== "string" || !TOOL_NAME_RE.test(tool.name)) {
      throw new Error("Each client tool needs a name of letters, digits, '_' or '-'");
    }
    if (seen.has(tool.name)) throw new Error(`Client tool '${tool.name}' is listed twice`);
    seen.add(tool.name);
    return {
      name: tool.name,
      description: typeof tool.description === "string" ? tool.description : "",
      inputSchema: isRecord(tool.inputSchema) ? tool.inputSchema : { type: "object", properties: {} },
      ...(isRecord(tool.annotations) ? { annotations: tool.annotations } : {}),
      ...(isRecord(tool._meta) ? { _meta: tool._meta } : {}),
    };
  });
}

/** Variables for the harness process, with everything that is not a plain name and string left out. */
export function parseSessionEnvironment(value: unknown): Record<string, string> {
  if (!isRecord(value)) return {};
  return Object.fromEntries(
    Object.entries(value).filter(
      (entry): entry is [string, string] =>
        /^[A-Za-z_][A-Za-z0-9_]*$/.test(entry[0]) && typeof entry[1] === "string",
    ),
  );
}

const clientToolError = (text: string): ClientToolResult => ({ text, isError: true });

/** Calls of one session that wait for its client. Each one is answered exactly once. */
export class PendingClientCalls {
  readonly #waiting = new Map<string, (result: ClientToolResult) => void>();

  get size(): number {
    return this.#waiting.size;
  }

  /** Registers a call, hands its id to `send`, and waits for the answer. */
  async call(
    send: (callId: string) => void,
    timeoutMs = CLIENT_TOOL_TIMEOUT_MS,
    signal?: AbortSignal,
  ): Promise<ClientToolResult> {
    if (signal?.aborted) return clientToolError("The tool call was cancelled.");
    const callId = `call-${NodeCrypto.randomUUID().slice(0, 12)}`;
    const { promise, resolve } = Promise.withResolvers<ClientToolResult>();
    const onAbort = () => resolve(clientToolError("The tool call was cancelled."));
    signal?.addEventListener("abort", onAbort, { once: true });
    const timer = setTimeout(
      () => resolve(clientToolError("eixo did not answer this call in time.")),
      timeoutMs,
    );
    timer.unref();
    this.#waiting.set(callId, resolve);
    try {
      send(callId);
      return await promise;
    } finally {
      clearTimeout(timer);
      signal?.removeEventListener("abort", onAbort);
      this.#waiting.delete(callId);
    }
  }

  answer(callId: string, result: ClientToolResult): boolean {
    const resolve = this.#waiting.get(callId);
    if (!resolve) return false;
    resolve(result);
    return true;
  }

  rejectAll(reason: string): void {
    for (const resolve of this.#waiting.values()) resolve(clientToolError(reason));
  }
}
