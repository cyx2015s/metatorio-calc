import { getContext, onDestroy, setContext, tick, type Component, type Snippet } from "svelte";
import type { ChosenDocument, GameDocumentTicket_Serialize as Ticket } from "$lib/runtime/game-bindings";
import { guardWindow, windowExit } from "./exit.svelte";
import {
  closeTab, discard, documentTab, documents, gameTabs, refreshTabs, saveTab, sheetTabs, type OpenRequest,
} from "./session.svelte";

export type Menu = Snippet<[close: () => void]>;
type History = "undo" | "redo";

// Each renderer owns inputs and domain commands. The window owns document
// actions, confirmation, writing to disk and the resulting tab publication.
type Controls = {
  readonly menu?: Menu;
  readonly title?: string;
  readonly draft?: boolean;
  readonly writing?: boolean;
  readonly blocked?: boolean;
  readonly writable?: boolean;
  readonly confirming?: boolean;
  readonly undoLabel?: string | null;
  readonly redoLabel?: string | null;
  busy(id: string | null): boolean;
  history?(action: History): void;
  flush?(): Promise<boolean>;
  saved?(ticket: Ticket, chosen: boolean): void;
  closed?(): Promise<void> | void;
};

type Editor = Controls & {
  readonly selection: string | null;
  select(id: string): void;
  open(source: ChosenDocument): Promise<void>;
  changed(revision: number): void;
};

export type EditorView = {
  game: string;
  load: () => Promise<{ default: Component<{ tab: DocumentPane }> }>;
};

type Sheet = Controls & { readonly game: string };

// A renderer can display one worksheet or several projects in a shared
// World. Only the renderer is kept alive. All file and history state comes
// from the workspace ticket, also when a different client changed it.
export class DocumentPane {
  view = $state.raw<Editor | Sheet | null>(null);
  reading = $state.raw<Pick<Ticket, "game" | "id"> | null>(null);
  opening = $state(false);
  saving = $state(false);

  component = $state.raw<Component<{ tab: DocumentPane }>>();

  constructor(readonly key: number, readonly renderer?: EditorView, readonly initial?: OpenRequest, ticket?: Ticket) {
    this.attach(ticket);
  }

  get editor() {
    return this.renderer?.game;
  }

  async ready() {
    if (this.renderer && !this.component) {
      this.component = (await this.renderer.load()).default;
      await tick();
    }
    if (!this.mounted) throw new Error("编辑器未能连接到工作区");
    return this.mounted;
  }

  bind(view: Editor | Sheet) {
    this.view = view;
    onDestroy(() => { this.view = null; });
  }

  attach(ticket?: Ticket) {
    this.reading = ticket ? {game: ticket.game, id: ticket.id} : null;
  }

  get mounted() {
    return this.view && "selection" in this.view ? this.view : null;
  }

  get game() {
    return this.editor ?? this.reading?.game ?? (this.view && "game" in this.view ? this.view.game : "");
  }

  get selection() {
    return this.mounted?.selection ?? this.reading?.id ?? null;
  }

  get ticket() {
    const id = this.selection;
    return id === null ? null : documentTab(this.game, id) ?? null;
  }

  get title() {
    if (this.editor && this.ticket) return this.ticket.title;
    return this.view?.title ?? this.ticket?.title ?? "打开文档";
  }

  get blocked() {
    return this.saving || !this.view || !!this.view.blocked;
  }

  get canSave() {
    return !!this.ticket && !!this.view?.writable && !this.blocked;
  }
}

const key = Symbol("document-tabs");
export function documentTabs(): DocumentTabs {
  return getContext(key);
}

export class DocumentTabs {
  readonly exit = windowExit();
  panes = $state.raw<DocumentPane[]>([]);
  current = $state.raw<DocumentPane | null>(null);
  #serial = 0;
  menuOpen = $state(false);
  closing = $state.raw<{ pane: DocumentPane; tab: Ticket | null; title: string; replace: boolean } | null>(null);

  get overlay() {
    return this.menuOpen || !!this.closing || !!document.querySelector("dialog:modal");
  }

  constructor() {
    setContext(key, this);
    guardWindow(() => ({
      drafts: this.panes.filter(p => p.view?.draft).map(p => ({ticket: p.ticket, title: p.title})),
      writing: this.panes.some(p => p.saving || p.view?.writing),
      confirming: !!this.closing || this.panes.some(p => p.view?.confirming),
    }));
    $effect(() => {
      // Local opens can publish before their IPC reply. Give their launcher
      // first claim. An external open must not steal the user's focus.
      if (this.panes.some(p => p.opening)) return;
      const missing = sheetTabs().filter(t => !this.panes.some(p => p.reading?.id === t.id && p.game === t.game));
      if (!missing.length) return;
      const pages = missing.map(t => new DocumentPane(++this.#serial, undefined, undefined, t));
      this.panes = [...this.panes, ...pages];
      this.current ??= pages[0];
    });
  }

  mount(views: EditorView[]) {
    this.panes = [...views.map(view => new DocumentPane(++this.#serial, view)), ...this.panes.filter(p => !p.editor)];
    this.current ??= this.panes.find(p => p.editor && gameTabs(p.editor).length) ?? null;
  }

  editor(game: string) {
    return this.panes.find(p => p.editor === game);
  }

  get pages() {
    return this.panes.flatMap(pane => {
      const tickets = pane.editor ? gameTabs(pane.editor) : [pane.ticket];
      // An empty editor only needs a page when the user actually visits it.
      if (!tickets.length && pane === this.current) return [this.page(pane, null)];
      return tickets.map(ticket => this.page(pane, ticket));
    });
  }

  private page(pane: DocumentPane, ticket: Ticket | null) {
    const id = ticket?.id ?? null;
    const shown = !ticket || id === pane.selection;
    const draft = shown && !!pane.view?.draft;
    return {
      key: ticket ? JSON.stringify([ticket.game, id]) : String(pane.key),
      game: pane.game,
      title: ticket && !shown ? ticket.title : pane.title,
      draft,
      modified: draft || !!ticket?.modified,
      busy: pane.saving && shown || !!pane.view?.busy(id),
      selected: this.current === pane && shown,
      select: () => {
        if (pane.editor) void this.openEditor(pane, null, id);
        else this.current = pane;
      },
    };
  }

  get selected() {
    return this.pages.find(page => page.selected);
  }

  canHistory(action: History) {
    const pane = this.current;
    return !!pane?.view?.history && !pane.blocked &&
      !!(action === "undo" ? pane.ticket?.can_undo : pane.ticket?.can_redo);
  }

  history(action: History) {
    if (this.canHistory(action)) this.current?.view?.history?.(action);
  }

  keydown(event: KeyboardEvent) {
    if (this.overlay || event.isComposing || event.defaultPrevented || this.exit.question || this.exit.busy) return;
    const pane = this.current;
    if (!pane) return;
    const mod = event.ctrlKey || event.metaKey;
    const key = event.key.toLowerCase();
    if ((key === "escape" && !pane.editor) || (mod && key === "w" && !event.altKey)) {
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

  add(initial?: OpenRequest) {
    const pane = new DocumentPane(++this.#serial, undefined, initial);
    this.panes = [...this.panes, pane];
    this.current = pane;
  }

  // The shell owns chooser handles regardless of whether they came from
  // the OS, a launcher or a shortcut in a game view.
  async openEditor(pane: DocumentPane, source: ChosenDocument | null = null, id?: string | null) {
    try {
      const view = await pane.ready();
      this.current = pane;
      if (source) await view.open(source);
      else if (id != null && view.selection !== id) view.select(id);
      return true;
    } catch (e) {
      this.exit.error = String(e);
      return false;
    } finally {
      discard(source);
    }
  }

  async pick(pane = this.current) {
    if (!pane?.editor) return false;
    try {
      const file = await documents.pickGameDocument();
      return !!file && await this.openEditor(pane, file);
    } catch (e) {
      this.exit.error = String(e);
      return false;
    }
  }

  async visit(from: DocumentPane, game: string, pick = false) {
    const target = this.editor(game);
    if (!target || from.ticket) return;
    if (await (pick ? this.pick(target) : this.openEditor(target)) && !from.view?.draft) this.remove(from);
  }

  remove(pane: DocumentPane) {
    const index = this.panes.indexOf(pane);
    if (index === -1) return;
    this.panes = this.panes.filter(item => item !== pane);
    if (this.current !== pane) return;
    const visible = (p: DocumentPane) => !p.editor || !!p.ticket;
    this.current = this.panes.slice(index).find(visible) ?? this.panes.slice(0, index).findLast(visible) ?? null;
  }

  requestClose(replace = false) {
    const pane = this.current;
    if (!pane || pane.blocked || this.closing || this.exit.busy || (pane.editor && !pane.ticket)) return;
    const {ticket, title} = pane;
    if (ticket?.modified || pane.view?.draft || (ticket && !replace)) {
      this.closing = {pane, tab: ticket, title, replace};
    } else void this.finish(pane, ticket, "discard", replace);
  }

  async confirm(save: boolean) {
    const question = this.closing;
    if (!question) return;
    this.closing = null;
    const {pane, tab, replace} = question;
    if (this.current !== pane || tab?.id !== pane.ticket?.id) {
      this.exit.error = "当前文档已切换，请重新选择要关闭的文档。";
      return;
    }
    await this.finish(pane, tab, save ? "close" : "discard", replace);
  }

  async save(as = false) {
    const pane = this.current;
    if (pane?.canSave && !this.closing && !this.exit.busy)
      await this.finish(pane, pane.ticket, as ? "saveAs" : "save");
  }

  // A confirmation always targets the displayed publication. Only a successful
  // submission by this very editor can advance the ticket before writing.
  private async finish(pane: DocumentPane, tab: Ticket | null,
    action: "save" | "saveAs" | "close" | "discard", replace = false) {
    const view = pane.view;
    if (!view || pane.blocked) return;
    const closing = action === "discard" || action === "close";
    pane.saving = true;
    try {
      if (action === "discard") {
        if (tab) await closeTab(tab);
      } else {
        if (!tab) return;
        const before = pane.ticket;
        if (view.flush && !await view.flush()) return;
        const live = pane.ticket;
        if (this.current !== pane || live?.id !== tab.id || this.exit.busy) return;
        if (before?.session !== live.session && tab.session === before?.session) tab = live;
        const choose = action === "saveAs" || !tab.file || tab.file.protected;
        const saved = await saveTab(tab, choose, closing);
        if (!saved) return;
        if (!closing) {
          await refreshTabs();
          if (pane.ticket?.session === saved.session && pane.ticket.file?.binding === saved.file?.binding)
            view.saved?.(saved, choose);
          return;
        }
      }
      if (tab) await refreshTabs();
      if (replace) pane.attach();
      if (!pane.editor && !replace) this.remove(pane);
      else await view.closed?.();
    } catch (e) {
      this.exit.error = String(e);
      await refreshTabs().catch(() => {});
    } finally {
      pane.saving = false;
    }
  }
}
