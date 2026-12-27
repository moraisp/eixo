// The MCP server that harnesses reach over HTTP on this machine: who calls, and the JSON-RPC around it.
import * as NodeHTTP from "node:http";

const MAX_MCP_BODY_BYTES = 4 * 1024 * 1024;

export interface McpHandlers<Session> {
  /** Each session has a token of its own, so a call says which one it belongs to. */
  readonly sessionOf: (token: string) => Session | undefined;
  readonly listTools: (session: Session, mode: "deferred" | "deferred-proxy") => ReadonlyArray<unknown>;
  /** Resolves with the result of the call; what it throws is told to the agent. `gone` ends when nobody waits any more. */
  readonly callTool: (session: Session, name: string, args: Record<string, unknown>, gone: AbortSignal) => Promise<unknown>;
}

/** Ends when an MCP client stops waiting for its answer. */
function callerGone(res: NodeHTTP.ServerResponse): AbortSignal {
  const gone = new AbortController();
  res.once("close", () => {
    if (!res.writableEnded) gone.abort();
  });
  return gone.signal;
}

export class McpEndpoint<Session> {
  readonly #handlers: McpHandlers<Session>;
  #server: NodeHTTP.Server | null = null;
  #starting: Promise<string> | null = null;
  #boundUrl: string | null = null;
  #closed = false;

  constructor(handlers: McpHandlers<Session>) {
    this.#handlers = handlers;
  }

  /** The loopback URL once bound, or null when closed or not yet listening. */
  boundUrl(): string | null {
    return this.#boundUrl;
  }

  /** The address of the server, which starts with the first session that needs it. */
  url(): Promise<string> {
    if (this.#closed) return Promise.reject(new Error("MCP server is closed"));
    if (this.#starting) return this.#starting;
    const start = new Promise<string>((resolve, reject) => {
      const server = NodeHTTP.createServer((req, res) => {
        void this.#handle(req, res).catch((err) => {
          if (!res.headersSent) {
            res.writeHead(500, { "Content-Type": "application/json" });
            res.end(JSON.stringify({ jsonrpc: "2.0", id: null, error: { code: -32603, message: String(err) } }));
          }
        });
      });
      server.once("error", (err) => {
        if (this.#starting === start) this.#starting = null;
        reject(err);
      });
      server.listen(0, "127.0.0.1", () => {
        if (this.#closed) {
          server.close();
          server.closeAllConnections();
          if (this.#starting === start) this.#starting = null;
          reject(new Error("MCP server was closed while starting"));
          return;
        }
        const addr = server.address();
        if (!addr || typeof addr === "string") {
          server.close();
          if (this.#starting === start) this.#starting = null;
          reject(new Error("Failed to bind loopback MCP server"));
          return;
        }
        server.unref();
        this.#server = server;
        this.#boundUrl = `http://127.0.0.1:${addr.port}/mcp`;
        resolve(this.#boundUrl);
      });
    });
    this.#starting = start;
    return start;
  }

  async close(): Promise<void> {
    this.#closed = true;
    const starting = this.#starting;
    const server = this.#server;
    this.#server = null;
    this.#starting = null;
    this.#boundUrl = null;
    if (server) {
      await new Promise<void>((resolve) => {
        server.close(() => resolve());
        // A call that waits for a person, or a connection kept alive, would hold it open.
        server.closeAllConnections();
      });
    } else if (starting) {
      await starting.catch(() => {});
    }
  }

  async #handle(req: NodeHTTP.IncomingMessage, res: NodeHTTP.ServerResponse): Promise<void> {
    if ((req.url ?? "").split("?")[0] !== "/mcp") {
      res.writeHead(404);
      res.end();
      return;
    }
    if (req.method === "DELETE") {
      res.writeHead(200);
      res.end();
      return;
    }
    if (req.method !== "POST") {
      res.writeHead(405);
      res.end();
      return;
    }
    const auth = req.headers.authorization ?? "";
    const token = auth.startsWith("Bearer ") ? auth.slice(7).trim() : "";
    const session = token ? this.#handlers.sessionOf(token) : undefined;
    if (!session) {
      res.writeHead(401, { "Content-Type": "application/json" });
      res.end(JSON.stringify({ jsonrpc: "2.0", id: null, error: { code: -32001, message: "Unauthorized" } }));
      return;
    }

    const chunks: Array<Buffer> = [];
    let totalBytes = 0;
    for await (const chunk of req) {
      const buf = Buffer.isBuffer(chunk) ? chunk : Buffer.from(chunk);
      totalBytes += buf.length;
      if (totalBytes > MAX_MCP_BODY_BYTES) {
        res.writeHead(413, { "Content-Type": "application/json" });
        res.end(JSON.stringify({ jsonrpc: "2.0", id: null, error: { code: -32600, message: "Request body too large" } }));
        return;
      }
      chunks.push(buf);
    }

    let msg: { id?: unknown; method?: string; params?: Record<string, unknown> };
    try {
      msg = JSON.parse(Buffer.concat(chunks).toString("utf8")) as { id?: unknown; method?: string; params?: Record<string, unknown> };
    } catch {
      res.writeHead(400, { "Content-Type": "application/json" });
      res.end(JSON.stringify({ jsonrpc: "2.0", id: null, error: { code: -32700, message: "Parse error" } }));
      return;
    }

    const writeJson = (body: unknown, status = 200) => {
      res.writeHead(status, { "Content-Type": "application/json" });
      res.end(JSON.stringify(body));
    };

    const id = msg.id ?? null;
    const method = msg.method ?? "";
    const params = msg.params ?? {};

    if (method.startsWith("notifications/")) {
      res.writeHead(202);
      res.end();
      return;
    }
    if (method === "initialize") {
      writeJson({
        jsonrpc: "2.0",
        id,
        result: {
          protocolVersion: "2025-06-18",
          capabilities: { tools: { listChanged: true } },
          serverInfo: { name: "eixo-mcp", version: "0.1.1" },
        },
      });
      return;
    }
    if (method === "ping") {
      writeJson({ jsonrpc: "2.0", id, result: {} });
      return;
    }
    if (method === "tools/list") {
      const exposureHeader = req.headers["t3-tool-exposure"];
      const mode = exposureHeader === "deferred" ? "deferred" : "deferred-proxy";
      writeJson({ jsonrpc: "2.0", id, result: { tools: this.#handlers.listTools(session, mode) } });
      return;
    }
    if (method === "tools/call") {
      const name = typeof params.name === "string" ? params.name : "";
      const args = (params.arguments && typeof params.arguments === "object" ? params.arguments : {}) as Record<string, unknown>;
      try {
        writeJson({ jsonrpc: "2.0", id, result: await this.#handlers.callTool(session, name, args, callerGone(res)) });
      } catch (err) {
        writeJson({
          jsonrpc: "2.0",
          id,
          result: {
            isError: true,
            content: [{ type: "text", text: err instanceof Error ? err.message : String(err) }],
          },
        });
      }
      return;
    }
    writeJson({ jsonrpc: "2.0", id, error: { code: -32601, message: `Method not found: ${method}` } });
  }
}
