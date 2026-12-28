// Requests that the bridge itself puts to the user: a Cursor action, a deferred MCP tool, a question,
// a secret. They look like a harness's own requests to the client, and are answered the same way.
import * as NodeCrypto from "node:crypto";

import type { ProviderApprovalDecision, ProviderUserInputAnswers } from "@t3tools/contracts";

export interface UserAnswer {
  readonly decision: ProviderApprovalDecision;
  readonly feedback?: string;
  readonly answers?: ProviderUserInputAnswers;
  /** Only for a secret. Whoever asked for it wipes it. */
  readonly secret?: Buffer;
}

const CANCELLED: UserAnswer = { decision: "cancel" };

/** The bridge's open requests of one session. Each one is answered exactly once. */
export class UserRequests {
  readonly #waiting = new Map<string, (answer: UserAnswer) => void>();

  has(id: string): boolean {
    return this.#waiting.has(id);
  }

  /** Shows a request and waits for the answer. Whoever gives up through `signal` counts as a cancel. */
  async ask(show: (id: string) => void, signal?: AbortSignal): Promise<UserAnswer & { readonly id: string }> {
    const id = `ask-${NodeCrypto.randomUUID().slice(0, 12)}`;
    if (signal?.aborted) return { ...CANCELLED, id };
    const { promise, resolve } = Promise.withResolvers<UserAnswer>();
    const giveUp = () => resolve(CANCELLED);
    this.#waiting.set(id, resolve);
    signal?.addEventListener("abort", giveUp, { once: true });
    try {
      show(id);
      return { ...(await promise), id };
    } finally {
      signal?.removeEventListener("abort", giveUp);
      this.#waiting.delete(id);
    }
  }

  answer(id: string, answer: UserAnswer): boolean {
    const resolve = this.#waiting.get(id);
    if (!resolve) return false;
    this.#waiting.delete(id);
    resolve(answer);
    return true;
  }

  cancelAll(): void {
    for (const id of [...this.#waiting.keys()]) this.answer(id, CANCELLED);
  }
}

/** Cursor and Pi have no built-in tool of their own to ask the user something. */
export const ASK_USER_TOOL = {
  name: "ask_user",
  description: "Ask the user up to 4 questions and wait. They pick an option or write their own answer.",
  inputSchema: {
    type: "object",
    properties: {
      questions: {
        type: "array",
        minItems: 1,
        maxItems: 4,
        items: {
          type: "object",
          properties: {
            header: { type: "string", description: "1-3 words" },
            question: { type: "string" },
            options: {
              type: "array",
              items: {
                type: "object",
                properties: { label: { type: "string" }, description: { type: "string" } },
                required: ["label"],
              },
            },
            multi_select: { type: "boolean" },
          },
          required: ["question"],
        },
      },
    },
    required: ["questions"],
  },
} as const;

export interface AskedQuestion {
  readonly id: string;
  readonly header: string;
  readonly question: string;
  readonly options: ReadonlyArray<{ readonly label: string; readonly description: string }>;
  readonly multiSelect: boolean;
  readonly allowCustomAnswer: true;
}

/** The agent's questions in the form harnesses use. Throws with a text for the agent. */
export function parseQuestions(input: unknown): ReadonlyArray<AskedQuestion> {
  const text = (value: unknown) => (typeof value === "string" ? value.trim() : "");
  const questions = (Array.isArray(input) ? input : []).slice(0, 4).map((raw, index) => {
    const question = (raw && typeof raw === "object" ? raw : {}) as Record<string, unknown>;
    const options = (Array.isArray(question.options) ? question.options : [])
      .map((option) => {
        const { label, description } = (typeof option === "string" ? { label: option } : (option ?? {})) as Record<string, unknown>;
        return { label: text(label), description: text(description) };
      })
      .filter((option) => option.label !== "");
    return {
      id: `q${index + 1}`,
      header: text(question.header) || "Question",
      question: text(question.question),
      options,
      multiSelect: question.multi_select === true && options.length > 0,
      allowCustomAnswer: true as const,
    };
  });
  if (questions.length === 0 || questions.some((question) => question.question === "")) {
    throw new Error("questions must be a list of { question, options }.");
  }
  return questions;
}

/** The answers as the agent reads them. */
export function answersText(questions: ReadonlyArray<AskedQuestion>, answers: ProviderUserInputAnswers): string {
  return questions
    .map(({ id, question }) => {
      const answer = (answers as Record<string, unknown>)[id];
      const said = Array.isArray(answer) ? answer.join(", ") : typeof answer === "string" ? answer : "";
      return `${question}\n→ ${said || "(no answer)"}`;
    })
    .join("\n\n");
}
