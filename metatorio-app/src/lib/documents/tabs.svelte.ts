import { getContext, setContext } from "svelte";
import { getCurrentWindow } from "@tauri-apps/api/window";
import type { UnlistenFn } from "@tauri-apps/api/event";
import type { InitialGame } from "$lib/runtime/game-bindings";

// A tab owns its native session, query, history and draft. The frame reads
// these getters directly, including while the visible tab is a project.
export type Pane = {
  readonly title: string;
  readonly modified: boolean;
  readonly busy: boolean;
  readonly writing: boolean;
  readonly confirming: boolean;
  stop(): void;
  showError(message: string): void;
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
  confirmingExit = $state(false);
  exiting = $state(false);
  error = $state("");
  #serial = 0;
  #watching = new Set<DocumentTab>();
  #guard?: Promise<UnlistenFn>;

  constructor() {
    setContext(key, this);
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

  get dirty() {
    return this.items.filter(tab => tab.pane?.modified);
  }

  // Tauri closes the entire WebView. One window listener prevents two
  // editors from independently confirming and replaying the same request.
  async #listen() {
    const guard: Promise<UnlistenFn> = this.#guard ??= getCurrentWindow().onCloseRequested(event => {
      event.preventDefault();
      if (this.#guard !== guard || this.exiting || this.confirmingExit) return;
      if (this.items.some(tab => tab.pane?.writing || tab.pane?.confirming)) return;
      if (this.dirty.length) this.confirmingExit = true;
      else void this.exit();
    });
    try {
      await guard;
    } catch (error) {
      if (this.#guard === guard) this.#guard = undefined;
      throw new Error("无法启用窗口关闭保护，请重试。" + String(error));
    }
  }

  async protect(tab: DocumentTab) {
    if (this.exiting || !this.items.includes(tab)) throw new Error("文档已关闭");
    this.#watching.add(tab);
    try {
      await this.#listen();
    } catch (error) {
      this.#watching.delete(tab);
      throw error;
    }
  }

  async #unlisten() {
    const guard = this.#guard;
    this.#guard = undefined;
    if (guard) await (await guard)();
  }

  async release(tab: DocumentTab) {
    this.#watching.delete(tab);
    if (!this.#watching.size) await this.#unlisten();
  }

  async exit() {
    if (this.exiting || this.items.some(tab => tab.pane?.writing)) return;
    this.confirmingExit = false;
    this.exiting = true;
    this.error = "";
    for (const tab of this.items) tab.pane?.stop();
    try {
      // A rejected system close must leave all drafts intact.
      await this.#unlisten();
      await getCurrentWindow().close();
      this.items = [];
      this.current = null;
    } catch (e) {
      let message = "无法关闭窗口。" + String(e);
      if (this.#watching.size) {
        try { await this.#listen(); }
        catch (failure) { message += " " + String(failure); }
      }
      if (this.current?.pane) this.current.pane.showError(message);
      else this.error = message;
    } finally {
      this.exiting = false;
    }
  }
}
