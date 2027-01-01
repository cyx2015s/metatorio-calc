import { getContext, onDestroy, setContext } from "svelte";
import { getCurrentWindow } from "@tauri-apps/api/window";
import type { UnlistenFn } from "@tauri-apps/api/event";
import { Resource } from "@tauri-apps/api/core";
import { documents, refreshTabs, installedGame } from "./session.svelte";

// Only unsubmitted drafts or pending UI actions belong to a view.
// Saved status and the single close reservation belong to the host.
type Review = {
  unsaved?: readonly string[];
  writing?: boolean;
  confirming?: boolean;
};

type Question = {
  unsaved: string[];
  updating: boolean;
  answer(accepted: boolean): void;
};

const key = Symbol("window-exit");
export function windowExit(): WindowExit {
  return getContext(key);
}

export function guardWindow(capture: () => Review) {
  const window = windowExit();
  const release = window.watch(capture);
  onDestroy(release);
}

export class WindowExit {
  busy = $state(false);
  question = $state.raw<Question | null>(null);
  error = $state("");
  #sources = new Set<() => Review>();
  #unlisten?: UnlistenFn;
  #disposed = false;

  constructor() {
    setContext(key, this);
    onDestroy(() => {
      this.#disposed = true;
      this.question?.answer(false);
      void this.#disconnect();
    });
  }

  watch(capture: () => Review) {
    this.#sources.add(capture);
    return () => { this.#sources.delete(capture); };
  }

  // Install once before publishing any editor, even in a window that
  // starts with only a project and never opens a second tab.
  async connect() {
    if (this.#unlisten) return;
    const unlisten = await getCurrentWindow().onCloseRequested(event => {
      event.preventDefault();
      void this.request();
    });
    if (this.#disposed) await unlisten();
    else this.#unlisten = unlisten;
  }

  async #disconnect() {
    const stop = this.#unlisten;
    if (stop) {
      await stop();
      this.#unlisten = undefined;
    }
  }

  /** Capture the exact tabs behind the prompt. An edit, a binding
   * change or a write from another client invalidates that approval. */
  async request(install?: () => Promise<void>) {
    if (this.#disposed || this.busy || this.question) return;
    this.error = "";
    const reviews = Array.from(this.#sources, capture => capture());
    if (reviews.some(s => s.confirming)) return;
    if (reviews.some(s => s.writing)) {
      this.error = "正在处理修改或保存，请在完成后重试。";
      return;
    }

    this.busy = true;
    let hold: Resource | undefined;
    try {
      const {tabs} = await refreshTabs();
      if (this.#disposed) return;
      const unsaved = tabs.filter(t => t.modified).map(t =>
        `${installedGame(t.game)?.label ?? t.game} · ${t.title} (#${t.id})`);
      unsaved.push(...reviews.flatMap(s => s.unsaved ?? []));
      if (unsaved.length) {
        const proceed = await new Promise<boolean>(answer => {
          this.question = { unsaved, updating: !!install, answer };
        });
        this.question = null;
        if (!proceed || this.#disposed) {
          this.busy = false;
          return;
        }
      }
      hold = new Resource(await documents.prepareWorkspaceExit(
        tabs.map(({ game, id, session, modified, file }) =>
          ({game, id, session, modified, binding: file?.binding ?? null}))));
      if (install) await install();
      else {
        await this.#disconnect();
        await getCurrentWindow().close();
      }
    } catch (error) {
      let message = (install ? "更新失败。" : "无法关闭窗口。") + String(error);
      try { await hold?.close(); }
      catch (failure) { message += " " + String(failure); }
      try { await this.connect(); }
      catch (failure) { message += " 关闭保护未能重新启用。" + String(failure); }
      this.error = message;
      this.busy = false;
    }
  }
}
