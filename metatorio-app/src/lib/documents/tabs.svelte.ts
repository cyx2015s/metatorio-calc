import { getContext, onDestroy, setContext, type Snippet } from "svelte";
import type { ChosenDocument, DocumentTab_Serialize as Ticket } from "$lib/runtime/game-bindings";
import { guardWindow, windowExit } from "./exit.svelte";
import { closeTab, discard, documentTab, documents, gameTabs, refreshTabs, saveTab } from "./session.svelte";

export type Menu = Snippet<[close: () => void]>;
type History = "undo" | "redo";

// Each renderer owns inputs and domain commands. The window owns document
// actions, confirmation, writing to disk and the resulting tab publication.
type Editor = {
  readonly menu?: Menu;
  readonly title?: string;
  readonly draft?: boolean;
  readonly writing?: boolean;
  readonly blocked?: boolean;
  readonly writable?: boolean;
  busy(id: string | null): boolean;
  history(action: History): void;
  flush(): Promise<boolean>;
  saved(ticket: Ticket, chosen: boolean): void;
  closed(): Promise<void> | void;
  readonly selection: string | null;
  select(id: string): void;
  open(source: ChosenDocument): Promise<void>;
  changed(revision: number): void;
};

const key = Symbol("document-tabs");
export function documentTabs(): DocumentTabs {
  return getContext(key);
}

// The editor owns the current scope and its drafts. There is no second
// list of open files or active project in the window.
export class DocumentTabs {
  readonly exit = windowExit();
  view = $state.raw<Editor | null>(null);
  saving = $state(false);
  menuOpen = $state(false);
  closing = $state.raw<Ticket | null>(null);

  constructor(readonly game: string) {
    setContext(key, this);
    guardWindow(() => ({
      drafts: this.view?.draft ? [{ticket: this.ticket, title: this.view.title ?? "项目"}] : [],
      writing: this.saving || this.view?.writing,
      confirming: !!this.closing,
    }));
  }

  bind(view: Editor) {
    this.view = view;
    onDestroy(() => { this.view = null; });
  }

  get overlay() {
    return this.menuOpen || !!this.closing || !!document.querySelector("dialog:modal");
  }

  get ticket() {
    const id = this.view?.selection;
    return id == null ? null : documentTab(this.game, id) ?? null;
  }

  get blocked() {
    return this.saving || !this.view || !!this.view.blocked;
  }

  get canSave() {
    return !!this.ticket && !!this.view?.writable && !this.blocked;
  }

  get pages() {
    return gameTabs(this.game).map(ticket => {
      const selected = ticket.id === this.view?.selection;
      return {
        key: ticket.id,
        title: ticket.title,
        modified: ticket.modified || selected && !!this.view?.draft,
        busy: selected && this.saving || !!this.view?.busy(ticket.id),
        selected,
        select: () => { if (!selected) this.view?.select(ticket.id); },
      };
    });
  }

  canHistory(action: History) {
    return !this.blocked && this.ticket?.[action] != null;
  }

  history(action: History) {
    if (this.canHistory(action)) this.view?.history(action);
  }

  keydown(event: KeyboardEvent) {
    if (this.overlay || event.isComposing || event.defaultPrevented || this.exit.question || this.exit.busy) return;
    const mod = event.ctrlKey || event.metaKey;
    const key = event.key.toLowerCase();
    if (mod && key === "w" && !event.altKey) {
      event.preventDefault();
      if (!event.repeat) this.requestClose();
      return;
    }
    if (!mod || event.altKey) return;
    if (key !== "s") {
      if (key !== "z" && key !== "y") return;
      if (event.target instanceof HTMLElement &&
        (event.target.isContentEditable || event.target.matches("input, textarea, select"))) return;
    }
    event.preventDefault();
    if (event.repeat) return;
    if (key === "s") void this.save(event.shiftKey);
    else this.history(key === "y" || event.shiftKey ? "redo" : "undo");
  }

  async open(source: ChosenDocument) {
    try {
      if (!this.view) throw new Error("编辑器尚未连接");
      await this.view.open(source);
    } catch (e) {
      this.exit.error = String(e);
    } finally {
      discard(source);
    }
  }

  async pick() {
    try {
      const file = await documents.pickGameDocument();
      if (file) await this.open(file);
    } catch (e) {
      this.exit.error = String(e);
    }
  }

  requestClose() {
    if (!this.blocked && !this.closing && !this.exit.busy) this.closing = this.ticket;
  }

  async confirm(save: boolean) {
    const tab = this.closing;
    this.closing = null;
    if (!tab) return;
    if (tab.id !== this.ticket?.id) {
      this.exit.error = "当前文档已切换，请重新选择要关闭的文档。";
      return;
    }
    await this.finish(tab, save ? "close" : "discard");
  }

  async save(as = false) {
    if (this.ticket && this.canSave && !this.closing && !this.exit.busy)
      await this.finish(this.ticket, as ? "saveAs" : "save");
  }

  // Only a successful draft submission from this editor may advance the
  // ticket between the user's confirmation and the filesystem operation.
  private async finish(tab: Ticket, action: "save" | "saveAs" | "close" | "discard") {
    const view = this.view;
    if (!view || this.blocked) return;
    const closing = action === "close";
    this.saving = true;
    try {
      if (action === "discard") await closeTab(tab);
      else {
        const before = this.ticket;
        if (!await view.flush()) return;
        const live = this.ticket;
        if (live?.id !== tab.id || this.exit.busy) return;
        if (before?.session !== live.session && tab.session === before?.session) tab = live;
        const choose = action === "saveAs" || !tab.file || tab.file.protected;
        const saved = await saveTab(tab, choose, closing);
        if (!saved) return;
        if (!closing) {
          await refreshTabs();
          if (this.ticket?.session === saved.session && this.ticket.file?.binding === saved.file?.binding)
            view.saved(saved, choose);
          return;
        }
      }
      await refreshTabs();
      await view.closed();
    } catch (e) {
      this.exit.error = String(e);
      await refreshTabs().catch(() => {});
    } finally {
      this.saving = false;
    }
  }
}
