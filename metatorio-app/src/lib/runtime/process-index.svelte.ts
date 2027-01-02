import type {
  CatalogPin_Deserialize as Pin, ProcessKey_Serialize as Key, ProcessOption_Serialize as Option,
} from "./bindings";
import type { Localize } from "../display-labels";
import { indexProcesses, processKey, type ProcessIndex } from "../mechanics/processes";
import { processLookup } from "./client";

// Deliberately strip the rest of the published catalog from every request.
export function catalogPin({ context_id, session, stamp, project }: Pin): Pin {
  return { context_id, session, stamp, project };
}

/** A rendered document, result or indicator requests only its own keys.
 * Coalesce reads in one render. A new installation gets a new cache,
 * including for missing keys. Never parse the provider's id in JS. */
export class InstalledProcesses implements ProcessIndex {
  private readonly status = new Map<string, "reading" | "ready">();
  private readonly waiting: Key[] = [];
  private options = $state.raw<Option[]>([]);
  private index = $derived.by(() => indexProcesses(this.options, this.localize));

  constructor(
    private pin: Pin | null,
    private localize: Localize,
    private current: () => boolean,
    private fail: (error: unknown) => void,
  ) {}

  lookup(key: Key) {
    if (!this.pin) return null;
    const id = processKey(key);
    if (!this.status.has(id)) {
      this.status.set(id, "reading");
      this.waiting.push(key);
      if (this.waiting.length === 1) queueMicrotask(() => this.read());
    }
    const option = this.index.lookup(key);
    return option ?? (this.status.get(id) === "ready" ? undefined : null);
  }

  private async read() {
    if (!this.pin || !this.current()) return;
    const batch = this.waiting.splice(0);
    const options: Option[] = [];
    let done = 0;
    try {
      while (done < batch.length) {
        const keys = batch.slice(done, done + 256);
        options.push(...await processLookup(this.pin, keys));
        if (!this.current()) return;
        done += keys.length;
      }
    } catch (error) {
      if (this.current()) this.fail(error);
    } finally {
      // A failed read says nothing about the existence of those modes.
      // Keep completed pages, release the rest for the next render or
      // picker opening. A failed first page cannot trigger a retry loop.
      for (const [i, key] of batch.entries()) {
        if (i < done) this.status.set(processKey(key), "ready");
        else this.status.delete(processKey(key));
      }
      if (done && this.current()) this.options = [...this.options, ...options];
    }
  }
}
