<script lang="ts">
  import { onDestroy, onMount, tick, untrack, type Snippet } from "svelte";
  import { discard, documents, hasEditor, listenWorkspace, refreshTabs, type OpenRequest } from "./session.svelte";
  import { WindowExit } from "./exit.svelte";
  import { DocumentTabs, type Menu } from "./tabs.svelte";
  import WindowMenu from "./WindowMenu.svelte";

  let { game, editor, tools, children }: {
    game: string;
    editor: Snippet;
    tools?: Menu;
    children?: Snippet;
  } = $props();
  const exit = new WindowExit();
  const tabs = untrack(() => new DocumentTabs(game));
  let mode = $state<"loading" | "ready" | "error">("loading");
  let stop: (() => void) | undefined;
  let disposed = false;
  let accepting = false;
  let waiting = $state.raw<OpenRequest[]>([]);
  let inbox = Promise.resolve();

  onDestroy(() => {
    disposed = true;
    stop?.();
    for (const item of waiting) discard(item);
  });

  async function open(request: OpenRequest) {
    if (disposed) return discard(request);
    await tabs.open(request);
  }

  function answer(accept: boolean) {
    const [next, ...rest] = waiting;
    if (!next) return;
    waiting = rest;
    if (accept) inbox = inbox.then(() => open(next)).catch(showFailure);
    else discard(next);
  }

  function showFailure(e: unknown) { exit.error = String(e); }

  function receive(startup = false) {
    // Opening a file may select an existing tab. That move is part of
    // this batch. Only a pending draft or an overlay should defer the rest.
    const blocked = () => !startup && (tabs.view?.draft || tabs.overlay || tabs.blocked || exit.busy || !!exit.question);
    const deferred = blocked();
    inbox = inbox.then(async () => {
      const batch = await documents.takeOpenRequests();
      for (const request of batch) {
        if (disposed) { discard(request); continue; }
        if (deferred || blocked() || waiting.length) {
          waiting = [...waiting, request];
          continue;
        }
        await open(request).catch(showFailure);
      }
    }).catch(showFailure);
  }
  let error = $state("");

  async function start() {
    mode = "loading";
    try {
      await exit.connect();
      stop?.();
      stop = await listenWorkspace(({ game, revision }) => {
        if (revision !== null && game === tabs.game) tabs.view?.changed(revision);
        void refreshTabs().catch(e => { if (!exit.busy) exit.error = String(e); });
      }, error => {
        if (error) showFailure(error);
        if (accepting) receive();
      });
      if (disposed) return stop();
      if (!hasEditor(game)) throw new Error("未安装工程编辑器");
      mode = "ready";
      await tick();
      if (disposed) return;
      accepting = true;
      receive(true);
    } catch (e) {
      error = String(e);
      mode = "error";
    }
  }

  function show(dialog: HTMLDialogElement) {
    dialog.showModal();
    return { destroy: () => dialog.close() };
  }

  const pages = $derived(tabs.pages);
  let nav = $state<HTMLElement>();
  $effect(() => {
    void pages.find(page => page.selected)?.key;
    // A long document list may scroll horizontally on narrow screens.
    nav?.querySelector('[aria-current="page"]')?.scrollIntoView({ block:"nearest", inline:"nearest" });
  });

  onMount(() => { void start(); });
</script>

<svelte:window onkeydown={event => tabs.keydown(event)} />

<div class="desk" inert={exit.busy}>
  {#if mode === "ready"}
    <div class="strip">
      <nav aria-label="已打开的文档" bind:this={nav}>
        {#each pages as page (page.key)}
          <button class="tab" aria-current={page.selected ? "page" : undefined}
            title={page.title} onclick={page.select}>
            <span>{page.title}</span>
            {#if page.busy}<small aria-label="处理中">…</small>{/if}
            {#if page.modified}<small class="dirty" aria-label="有修改">●</small>{/if}
          </button>
        {/each}
      </nav>
      <button class="new" aria-label="打开项目" title="在新标签打开工程" disabled={tabs.blocked} onclick={() => tabs.pick()}>＋<span>打开项目</span></button>
        <div class="actions" role="group" aria-label="当前文档操作">
          <button aria-label="撤销" title={`撤销 ${tabs.ticket?.undo ?? ""} (Ctrl+Z)`}
            disabled={!tabs.canHistory("undo")} onclick={() => tabs.history("undo")}>↶</button>
          <button aria-label="重做" title={`重做 ${tabs.ticket?.redo ?? ""} (Ctrl+Shift+Z)`}
            disabled={!tabs.canHistory("redo")} onclick={() => tabs.history("redo")}>↷</button>
          <button title={tabs.ticket?.file && !tabs.ticket.file.protected ? `保存到 ${tabs.ticket.file.name} (Ctrl+S)` : "保存 (Ctrl+S)"} disabled={!tabs.canSave} onclick={() => tabs.save()}>保存</button>
          <button title="另存为 (Ctrl+Shift+S)" disabled={!tabs.canSave} onclick={() => tabs.save(true)}>另存为…</button>
          <button aria-label="关闭文档" title="关闭文档 (Ctrl+W)" disabled={tabs.blocked || !tabs.ticket}
            onclick={() => tabs.requestClose()}>×</button>
        </div>
      <WindowMenu {tools} editor={tabs.view?.menu} />
    </div>
  {/if}
  {@render children?.()}
  {#if waiting.length}
    {@const next = waiting[0]}
    <div class="inbox">
      <span role="status" title={next.name}>
        收到 {waiting.length} 个打开请求 · {next.name}
      </span>
      <button class="btn primary" disabled={tabs.blocked} onclick={() => answer(true)}>打开文档</button>
      <button class="btn" onclick={() => answer(false)}>忽略打开请求</button>
    </div>
  {/if}
  {#if exit.error}
    <div role="alert">{exit.error} <button class="btn" onclick={() => (exit.error = "")}>知道了</button></div>
  {/if}

  {#if mode === "ready"}
    <div class="page" inert={tabs.saving}>{@render editor()}</div>
  {:else}
    <main>
      <h1>切向量化</h1>
      {#if mode === "loading"}
        <p role="status">正在连接宿主…</p>
      {:else}
        <p role="alert">{error}</p>
        <button class="btn" onclick={start}>重试连接</button>
      {/if}
    </main>
  {/if}
</div>

{#if tabs.closing}
  {@const request = tabs.closing}
  <dialog class="confirm" aria-label="关闭文档" use:show
    oncancel={e => { e.preventDefault(); tabs.closing = null; }}>
    <h3>关闭「{request.title}」？</h3>
    <p>关闭会移除当前文档，未保存的修改和未提交的草稿将丢失。</p>
    <footer>
      <button class="btn ghost" onclick={() => (tabs.closing = null)}>继续编辑</button>
      {#if tabs.canSave}
        <button class="btn primary" onclick={() => tabs.confirm(true)}>保存并关闭</button>
      {/if}
      <button class="btn danger" onclick={() => tabs.confirm(false)}>不保存关闭</button>
    </footer>
  </dialog>
{/if}

{#if exit.question}
  {@const question = exit.question}
  <dialog class="confirm" aria-label={"确认" + question.action} use:show
    oncancel={e => { e.preventDefault(); question.answer(false); }}>
    <h3>{question.action === "更新" ? "放弃修改并安装更新？" : question.action === "重启" ? "放弃修改并重启？" : "放弃修改并关闭窗口？"}</h3>
    <p>以下内容有未保存的修改或未应用的草稿。要保留这些内容，请先继续编辑，保存工程。</p>
    <ul>{#each question.unsaved as title}<li>{title}</li>{/each}</ul>
    <footer>
      <button class="btn primary" onclick={() => question.answer(false)}>继续编辑</button>
      <button class="btn" onclick={() => question.answer(true)}>放弃并{question.action}</button>
    </footer>
  </dialog>
{/if}

<style>
  .inbox { display: flex; gap: 8px; align-items: center; padding: 6px 10px;
    flex-wrap: wrap; background: var(--panel); border-bottom: 1px solid var(--line); }
  .inbox span:first-child { flex: 1 1 14rem; overflow: hidden; text-overflow: ellipsis; white-space: nowrap; }
  .desk { height: 100dvh; display: flex; flex-direction: column; overflow: hidden; }
  .page { flex: 1; min-height: 0; min-width: 0; }
  main { width: min(36rem, 100%); margin: 0 auto; padding: 12vh 24px 24px; overflow: auto; overflow-wrap: anywhere; }
  .strip { display: flex; flex: none; align-items: center; background: var(--bg); border-bottom: 1px solid var(--line); }
  nav { display: flex; min-width: 0; overflow-x: auto; scrollbar-width: thin; }
  .strip button { display: inline-flex; gap: 6px; align-items: center; justify-content: center;
    height: 35px; padding-inline: 12px; flex: none; color: var(--muted); border: 0;
    background: transparent; cursor: pointer; white-space: nowrap; font: inherit; }
  .strip .tab { border-inline-end: 1px solid var(--line); max-width: min(270px, 47vw); }
  .tab span { overflow: hidden; text-overflow: ellipsis; }
  .tab small { color: var(--muted); }
  .tab .dirty { color: var(--warn); }
  .strip button:hover:not(:disabled) { color: var(--text); background: var(--card-hover); }
  .strip button:disabled { opacity: .45; cursor: default; }
  .strip button:focus-visible { outline-offset: -2px; }
  nav [aria-current] { color: var(--text); box-shadow: inset 0 -2px var(--accent); background: var(--panel); }
  .strip .new { color: var(--accent); }
  .actions { display: flex; padding-inline: 6px; margin-left: auto; border-left: 1px solid var(--line); }
  .actions button { padding-inline: 8px; }
  .actions button[aria-label] { font-size: 17px; }
  @media (max-width: 710px) {
    .new span { display: none; }
    .actions button, .strip .new { padding-inline: 6px; }
    nav { flex: 1; }
  }
  [role="alert"] { color: var(--warn); }
  .confirm { width: min(410px, 84vw); padding: 20px; color: var(--text); background: var(--panel);
    border: 1px solid var(--line-strong); border-radius: 12px; overflow-wrap: anywhere; }
  .confirm::backdrop { background: var(--backdrop); }
  .confirm h3 { margin: 0; }
  .confirm ul { max-height: 32vh; overflow-y: auto; }
  footer { display: flex; gap: 10px; justify-content: end; }
</style>
