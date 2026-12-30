import type {
  CatalogPin_Deserialize as Pin, ProcessKey_Serialize as Key, ProcessOption_Serialize as Option,
} from "./bindings";
import type { Localize } from "../display-labels";
import { indexProcesses, processKey, type ProcessIndex } from "../mechanics/processes";
import { processLookup } from "./client";

// Deliberately strip the rest of the published catalog from every request.
export function catalogPin({ context_id, session, stamp }: Pin): Pin {
  return { context_id, session, stamp };
}

/** A rendered document, result or indicator requests only its own keys.
 * Coalesce reads in one render. A new installation gets a new cache,
 * including for missing keys. Never parse the provider's id in JS. */
export class InstalledProcesses implements ProcessIndex {
  private readonly requested = new Set<string>();
  private readonly waiting: Key[] = [];
  private readonly resolved = new Set<string>();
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
    if (!this.requested.has(id)) {
      this.requested.add(id);
      this.waiting.push(key);
      if (this.waiting.length === 1) queueMicrotask(() => this.read());
    }
    const option = this.index.lookup(key);
    return option ?? (this.resolved.has(id) ? undefined : null);
  }

  private async read() {
    if (!this.pin || !this.current()) return;
    const batch = this.waiting.splice(0);
    const options: Option[] = [];
    try {
      for (let i = 0; i < batch.length; i += 256) {
        options.push(...await processLookup(this.pin, batch.slice(i, i + 256)));
        if (!this.current()) return;
      }
      for (const key of batch) this.resolved.add(processKey(key));
      this.options = [...this.options, ...options];
    } catch (error) {
      if (this.current()) this.fail(error);
    }
  }
}
