import { getContext, setContext } from "svelte";
import { windowExit } from "./exit.svelte";
import type { InitialGame } from "$lib/runtime/game-bindings";

// The active editor supplies the commands, including its own draft policy.
// Keep the toolbar and shortcuts on the same live accessors, never on a
// cached session token or the last editor to finish a background task.
export type Actions = {
  readonly undo?: () => void;
  readonly redo?: () => void;
  readonly save?: () => void;
  readonly saveAs?: () => void;
  readonly undoLabel?: string | null;
  readonly redoLabel?: string | null;
  readonly escape?: () => void;
  readonly blocked?: boolean;
};

export type Pane = {
  readonly title: string;
  readonly game: string;
  readonly modified: boolean;
  readonly busy: boolean;
};

type Editor = {
  readonly pages: readonly (Pane & {
    id: number;
    selected: boolean;
    select: () => void;
  })[];
  readonly actions: Actions;
};

export class DocumentTab {
  pane = $state.raw<Pane & Actions | null>(null);
  constructor(readonly id: number, readonly initial: InitialGame | null) {}
}

const key = Symbol("document-tabs");
export function documentTabs(): DocumentTabs {
  return getContext(key);
}

export class DocumentTabs {
  items = $state.raw<DocumentTab[]>([]);
  current = $state.raw<DocumentTab | null>(null);
  editor = $state.raw<Editor | null>(null);

  get active() {
    return this.current ? this.current.pane : this.editor?.actions;
  }

  keydown(event: KeyboardEvent) {
    if (event.isComposing || event.defaultPrevented || this.exit.question || this.exit.busy) return;
    const active = this.active;
    if (!active) return;
    if (event.key === "Escape" && !event.repeat && active.escape && !active.blocked) {
      event.preventDefault();
      active.escape();
      return;
    }
    if (!(event.ctrlKey || event.metaKey) || event.altKey) return;
    const key = event.key.toLowerCase();
    if (key !== "s") {
      if (key !== "z" && key !== "y") return;
      if (event.target instanceof HTMLElement &&
        (event.target.isContentEditable || event.target.matches("input, textarea, select"))) return;
    }
    event.preventDefault();
    if (event.repeat || active.blocked) return;
    if (key === "s") (event.shiftKey ? active.saveAs : active.save)?.();
    else (key === "y" || event.shiftKey ? active.redo : active.undo)?.();
  }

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
