import { getContext, setContext, type Snippet } from "svelte";
import { SvelteMap } from "svelte/reactivity";
import type { ChosenDocument, GameDocumentTicket_Serialize as Ticket } from "$lib/runtime/game-bindings";
import type { OpenRequest } from "./session.svelte";
import { windowExit } from "./exit.svelte";
import { documentTab, gameTabs, sheetTabs } from "./session.svelte";

export type Menu = Snippet<[close: () => void]>;

export type Actions = {
  readonly menu?: Menu;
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
  readonly draft: boolean;
  readonly modified: boolean;
  readonly busy: boolean;
};

// A mounted editor can render several tabs in the same component. It
// supplies commands and local drafts. The host supplies the documents.
type Editor = {
  selection: string | null;
  select(id: string): void;
  open(source: ChosenDocument): Promise<unknown>;
  busy(id: string | null): boolean;
  draft(id: string): boolean;
  changed(revision: number): void;
  actions: Actions;
};

export class DocumentTab {
  pane = $state.raw<Pane & Actions | null>(null);
  // A launcher can become a reader and return to the picker. Its local
  // key is for the DOM only. File status and history live on the host tab.
  reading = $state.raw<Pick<Ticket, "game" | "id"> | null>(null);
  opening = $state(false);

  constructor(readonly id: number, readonly initial: OpenRequest | null, ticket?: Ticket) {
    this.attach(ticket);
  }

  attach(ticket?: Ticket) {
    this.reading = ticket ? {game: ticket.game, id: ticket.id} : null;
  }

  get ticket() {
    const key = this.reading;
    return key ? documentTab(key.game, key.id) ?? null : null;
  }
}

const key = Symbol("document-tabs");
export function documentTabs(): DocumentTabs {
  return getContext(key);
}

export class DocumentTabs {
  readonly exit = windowExit();
  readonly editors = new SvelteMap<string, Editor>();
  items = $state.raw<DocumentTab[]>([]);
  current = $state.raw<DocumentTab | string | null>(null);
  #serial = 0;
  menuOpen = $state(false);

  get overlay() {
    return this.menuOpen || !!document.querySelector("dialog:modal");
  }

  constructor() {
    setContext(key, this);
    $effect(() => {
      // A local open publishes before its IPC reply. Let the launcher
      // claim that tab first. Attach other clients' tabs without stealing focus.
      if (this.items.some(tab => tab.opening)) return;
      const missing = sheetTabs().filter(t => !this.items.some(({reading}) => reading?.id === t.id && reading.game === t.game));
      if (!missing.length) return;
      const pages = missing.map(t => new DocumentTab(++this.#serial, null, t));
      this.items = [...this.items, ...pages];
      this.current ??= pages[0];
    });
  }

  get active() {
    const view = this.current;
    return typeof view === "string" ? this.editors.get(view)?.actions : view?.pane;
  }

  get pages() {
    const pages: (Pane & { key: string; selected: boolean; select(): void })[] = [];
    for (const [game, view] of this.editors) {
      const tabs = gameTabs(game);
      // Keep an empty editor accessible so it can create its first document.
      for (const tab of tabs.length ? tabs : [null]) {
        const id = tab?.id ?? null;
        const draft = !!tab && view.draft(tab.id);
        pages.push({
          key: JSON.stringify([game, id]),
          title: tab?.title || "项目", game, draft,
          modified: draft || !!tab?.modified,
          busy: view.busy(id),
          selected: this.current === game && (id === null || view.selection === id),
          select: () => {
            if (id !== null) view.select(id);
            this.current = game;
          },
        });
      }
    }
    for (const tab of this.items) {
      const pane = tab.pane;
      if (pane) pages.push({
        key: String(tab.id), title: pane.title, game: pane.game, busy: pane.busy, modified: pane.modified, draft: pane.draft,
        selected: tab === this.current, select: () => { this.current = tab; },
      });
    }
    return pages;
  }

  get selected() {
    return this.pages.find(page => page.selected);
  }

  keydown(event: KeyboardEvent) {
    if (this.overlay || event.isComposing || event.defaultPrevented || this.exit.question || this.exit.busy) return;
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

  add(initial: OpenRequest | null = null) {
    const tab = new DocumentTab(++this.#serial, initial);
    this.items = [...this.items, tab];
    this.current = tab;
  }

  close(tab: DocumentTab) {
    const index = this.items.indexOf(tab);
    if (index === -1) return;
    this.items = this.items.filter(item => item !== tab);
    if (this.current === tab)
      this.current = this.items[index] ?? this.items[index - 1] ?? this.editors.keys().next().value ?? null;
  }
}
