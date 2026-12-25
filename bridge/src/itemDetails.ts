// The latest items of a session with all that they returned, for tools that are unfolded and for handing over.
import type { OrchestrationV2TurnItem } from "@t3tools/contracts";

const MAX_ITEMS = 256;
/** Without this limit a few sessions with long outputs fill the heap, and the daemon dies for all panes. */
export const MAX_ITEM_CHARS = 4 * 1024 * 1024;

function charsIn(value: unknown): number {
  if (typeof value === "string") return value.length;
  if (typeof value !== "object" || value === null) return 0;
  let sum = 0;
  for (const part of Object.values(value)) sum += charsIn(part);
  return sum;
}

export class ItemDetails extends Map<string, OrchestrationV2TurnItem> {
  readonly #chars = new Map<string, number>();
  #total = 0;

  override set(id: string, item: OrchestrationV2TurnItem): this {
    this.delete(id);
    const chars = charsIn(item);
    this.#chars.set(id, chars);
    this.#total += chars;
    super.set(id, item);
    for (const oldest of this.keys()) {
      if (oldest === id || (this.size <= MAX_ITEMS && this.#total <= MAX_ITEM_CHARS)) break;
      this.delete(oldest);
    }
    return this;
  }

  override delete(id: string): boolean {
    this.#total -= this.#chars.get(id) ?? 0;
    this.#chars.delete(id);
    return super.delete(id);
  }

  override clear(): void {
    this.#chars.clear();
    this.#total = 0;
    super.clear();
  }
}
