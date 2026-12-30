import { getContext, onDestroy, setContext } from "svelte";
import { getCurrentWindow } from "@tauri-apps/api/window";
import type { UnlistenFn } from "@tauri-apps/api/event";

// Capture the exact decision the user is about to see, including panes
// which are mounted but hidden. Only a shared writer needs a final hold.
type Review = {
  unsaved?: readonly string[];
  writing?: boolean;
  confirming?: boolean;
  hold?: () => Promise<{ close(): Promise<void> }>;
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

  // An update can exit the process without a close-request event. Take
  // the snapshot *after* download, immediately before installing.
  async request(install?: () => Promise<void>) {
    if (this.#disposed || this.busy || this.question) return;
    this.error = "";
    const reviews = Array.from(this.#sources, capture => capture());
    if (reviews.some(s => s.confirming)) return;
    if (reviews.some(s => s.writing)) {
      this.error = "正在处理修改或保存，请在完成后重试。";
      return;
    }
    const unsaved = reviews.flatMap(s => s.unsaved ?? []);
    if (unsaved.length) {
      const proceed = await new Promise<boolean>(answer => {
        this.question = { unsaved, updating: !!install, answer };
      });
      this.question = null;
      if (!proceed || this.#disposed) return;
    }

    this.busy = true;
    const holds = [];
    try {
      for (const review of reviews) {
        if (review.hold) holds.push(await review.hold());
      }
      if (install) {
        await install();
      } else {
        // Replaying close with our own listener attached would recurse.
        await this.#disconnect();
        await getCurrentWindow().close();
      }
      // On success the host owns the holds until the process terminates.
      // Do not allow new edits while waiting for the OS to remove the view.
    } catch (error) {
      let message = (install ? "更新失败。" : "无法关闭窗口。") + String(error);
      for (const hold of holds) {
        try { await hold.close(); }
        catch (failure) { message += " " + String(failure); }
      }
      try { await this.connect(); }
      catch (failure) { message += " 关闭保护未能重新启用。" + String(failure); }
      this.error = message;
      this.busy = false;
    }
  }
}
