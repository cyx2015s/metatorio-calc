import { getContext, setContext } from "svelte";
import { windowExit } from "./exit.svelte";
import type { InitialGame } from "$lib/runtime/game-bindings";

// A tab owns its native session, query, history and draft. The frame reads
// these getters directly, including while the visible tab is a project.
export type Pane = {
  readonly title: string;
  readonly modified: boolean;
  readonly busy: boolean;
  keydown(event: KeyboardEvent): void;
};

export class DocumentTab {
  pane = $state.raw<Pane | null>(null);
  constructor(readonly id: number, readonly initial: InitialGame | null) {}
}

const key = Symbol("document-tabs");
export function documentTabs(): DocumentTabs {
  return getContext(key);
}

export class DocumentTabs {
  items = $state.raw<DocumentTab[]>([]);
  current = $state.raw<DocumentTab | null>(null);
  readonly exit = windowExit();
  #serial = 0;

  constructor() {
    setContext(key, this);
  }

  get acceptsWorkspaceFiles() {
    return !this.current && !this.exit.busy && !this.exit.question;
  }

  add(initial: InitialGame | null = null) {
    const tab = new DocumentTab(++this.#serial, initial);
    this.items = [...this.items, tab];
    this.current = tab;
  }

  close(tab: DocumentTab) {
    const index = this.items.indexOf(tab);
    if (index === -1) return;
    this.items = this.items.filter(item => item !== tab);
    if (this.current === tab) this.current = this.items[index] ?? this.items[index - 1] ?? null;
  }
}
