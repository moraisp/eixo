/**
 * Fits a whole conversation into a harness that does not have it. The client writes the
 * conversation as turns, `## Turn 3`, with what tools returned between `<output>` lines.
 */

/** For a model that does not say how large its context is. The smallest one in common use. */
export const DEFAULT_CONTEXT_WINDOW = 200_000;

/** Room for the harness's own instructions and tools, the prompt, and the first work on it. */
const RESERVED_TOKENS = 40_000;
/** Prose has about four bytes in a token, code and paths fewer. */
const BYTES_PER_TOKEN = 3;

/**
 * Harnesses that cut a long prompt without a word, whatever the model could take, and the bytes they
 * keep. The user's own words are at the end of the prompt, so they would be the first to go.
 */
const MAX_PROMPT_BYTES: Readonly<Record<string, number>> = { antigravity: 192_000 };
/** Room for what the harness puts around a prompt, and for our short notes. */
const RESERVED_PROMPT_BYTES = 16_000;
/** With less than this, summarizing a long conversation would take too many parts. */
const MIN_HANDOFF_BYTES = 32_000;

const TURN_START = "\n## Turn ";
const OUTPUT_BLOCK = /^<output>\n[\s\S]*?\n<\/output>\n?/gmu;

const byteLength = (text: string) => Buffer.byteLength(text);

/** How many bytes of conversation fit in a context that is compacted at `compactPoint` tokens. */
export function handoffLimit(compactPoint: number): number {
  return Math.floor(Math.max(compactPoint - RESERVED_TOKENS, compactPoint / 4) * BYTES_PER_TOKEN);
}

/** The largest handoff that fits in one prompt of the harness together with `others`, in bytes. */
export function promptHandoffLimit(driver: string, others: ReadonlyArray<string | null>): number {
  const taken = others.reduce((sum, text) => sum + byteLength(text ?? ""), RESERVED_PROMPT_BYTES);
  return Math.max(MIN_HANDOFF_BYTES, (MAX_PROMPT_BYTES[driver] ?? Infinity) - taken);
}

/** Says what the conversation is, or the model may take the last message in it for a request. */
export function introduceHandoff(conversation: string): string {
  return [
    "[Context handoff]",
    "This conversation was held with another agent, and you take it over. It is history, not a new request. Files may have changed since a tool showed them.",
    "",
    conversation,
    "",
    "[End of the handoff]",
  ].join("\n");
}

/** The index up to which `text` has at most `maxBytes`. */
function indexAtBytes(text: string, maxBytes: number): number {
  const bytes = Buffer.from(text);
  if (bytes.length <= maxBytes) return text.length;
  // A character cut in half decodes to a replacement character.
  return bytes.subarray(0, maxBytes).toString("utf8").replace(/\uFFFD+$/u, "").length;
}

/** Pieces of at most `maxBytes`, cut between turns where that leaves no piece half empty. */
export function splitConversation(text: string, maxBytes: number): Array<string> {
  const parts: Array<string> = [];
  let rest = text;
  while (byteLength(rest) > maxBytes) {
    const most = Math.max(1, indexAtBytes(rest, maxBytes));
    const near = (mark: string) => {
      const at = rest.lastIndexOf(mark, most - 1) + 1;
      return at > most / 2 ? at : 0;
    };
    const cut = near(TURN_START) || near("\n") || most;
    parts.push(rest.slice(0, cut));
    rest = rest.slice(cut);
  }
  if (rest) parts.push(rest);
  return parts;
}

/** Splits off the end of the conversation that has at most `maxBytes`, from a turn's start if one is near. */
function splitRecent(text: string, maxBytes: number): { older: string; recent: string } {
  const least = indexAtBytes(text, Math.max(0, byteLength(text) - maxBytes));
  const near = (mark: string) => {
    const at = text.indexOf(mark, least) + 1;
    return at > 0 && at - least < (text.length - least) / 2 ? at : 0;
  };
  const cut = near(TURN_START) || near("\n") || least;
  return { older: text.slice(0, cut), recent: text.slice(cut) };
}

export interface FittedHandoff {
  readonly text: string;
  /** What had to give for it to fit, for the user to see. Null when all of it is there. */
  readonly loss: "outputs" | "summary" | null;
}

/**
 * Makes a conversation fit in `maxBytes`. The newer half of the room goes to the latest turns as
 * they are. Older ones lose what their tools returned, and if that is not enough they are
 * summarized: `summarize` gets one part after the other, each with the summary of those before.
 * Its failure is the caller's, so that nothing gets lost without a word.
 */
export async function fitHandoff(
  conversation: string,
  maxBytes: number,
  summarize: (part: string, summaryBefore: string) => Promise<string>,
): Promise<FittedHandoff> {
  if (byteLength(conversation) <= maxBytes) return { text: conversation, loss: null };
  const half = Math.max(256, Math.floor(maxBytes / 2) - 100);
  const { older, recent } = splitRecent(conversation, half);
  const slim = older.replace(OUTPUT_BLOCK, "");
  if (byteLength(slim) <= half) {
    return { text: `(What tools returned in the older turns is left out.)\n\n${slim}${recent}`, loss: "outputs" };
  }
  let summary = "";
  for (const part of splitConversation(slim, half)) summary = await summarize(part, summary);
  return { text: `## Summary of the older turns\n\n${summary}\n\n${recent}`, loss: "summary" };
}

export function summaryPrompt(part: string, summaryBefore: string): string {
  return [
    "Below is part of a conversation between a user and a coding agent. Another agent goes on with the work and gets your summary in place of it, so the summary has to hold all that is needed:",
    "- what the user wants, and every instruction, correction and preference that still holds, in their own words when short",
    "- decisions and the reasons for them",
    "- files that were read or changed, and how",
    "- commands and results that matter, problems and how they were solved",
    "- what is done, what is under way and what is open",
    "",
    "Do not use tools, do not go on with the work and do not answer the conversation. Reply with the summary only, in at most 2,000 words.",
    ...(summaryBefore
      ? ["", "This is the summary of what came before. Work it into yours:", "<summary>", summaryBefore, "</summary>"]
      : []),
    "",
    "<conversation>",
    part,
    "</conversation>",
  ].join("\n");
}

const MAX_TRANSCRIPT_ENTRIES = 1_000;

export function formatMessages(entries: ReadonlyArray<{ role: "user" | "assistant"; text: string }>): string {
  return entries.map((e) => `${e.role === "user" ? "User" : "Assistant"}: ${e.text}`).join("\n\n");
}

export function pushTranscriptEntry(
  entries: Array<{ role: "user" | "assistant"; text: string }>,
  role: "user" | "assistant",
  text: string,
): void {
  entries.push({ role, text });
  if (entries.length > MAX_TRANSCRIPT_ENTRIES) entries.splice(0, entries.length - MAX_TRANSCRIPT_ENTRIES);
}

export function dropTranscriptSummaryTurns(
  entries: Array<{ role: "user" | "assistant"; text: string }>,
  turnsToDrop: number,
): void {
  if (turnsToDrop <= 0 || entries.length === 0) return;
  let dropped = 0;
  while (entries.length > 0 && dropped < turnsToDrop) {
    const last = entries.pop();
    if (last?.role === "user") {
      dropped += 1;
    }
  }
}

export function wrapHandoffPrompt(context: string | null, text: string): string {
  return context ? `${introduceHandoff(context)}\n\n${text}` : text;
}
