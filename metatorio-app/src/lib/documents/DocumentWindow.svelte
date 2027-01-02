<script lang="ts">
  import { onDestroy, onMount, type Snippet } from "svelte";
  import {
    discard, documentReaders, documents, hasEditor, installedGame, listenWorkspace,
    nativeGames, refreshTabs, type OpenRequest,
  } from "./session.svelte";
  import { WindowExit } from "./exit.svelte";
  import { DocumentTabs, type Menu, type EditorView } from "./tabs.svelte";
  import GameDocument from "./GameDocument.svelte";

  import WindowMenu from "./WindowMenu.svelte";

  let { views = [], tools, children }: {
    views?: EditorView[];
    tools?: Menu;
    children?: Snippet;
  } = $props();
  const installed = $derived(views.filter(view => hasEditor(view.game)));
  const exit = new WindowExit();
  const tabs = new DocumentTabs();
  let mode = $state<"loading" | "ready" | "error">("loading");
  let stop: (() => void) | undefined;
  let disposed = false;
  let accepting = false;
  let waiting = $state.raw<OpenRequest[]>([]);
  let reader = $state("");
  let inbox = Promise.resolve();

  onDestroy(() => {
    disposed = true;
    stop?.();
    for (const item of waiting) discard(item.source);
  });

  function choose(batch: OpenRequest[]) {
    waiting = batch;
    reader = batch[0]?.game ?? tabs.selected?.game ?? documentReaders()[0]?.id ?? "";
  }

  async function open(request: OpenRequest) {
    const { game, source } = request;
    if (disposed) return discard(source);
    if (game && hasEditor(game)) {
      const editor = tabs.editor(game);
      if (editor) {
        await tabs.openEditor(editor, source);
        return;
      }
    } else if (nativeGames().length && (!game || nativeGames().some(g => g.id === game))) {
      tabs.add(request);
      return;
    }
    discard(source);
    throw new Error(`没有可用的文档加载器 ${game ?? ""}`);
  }

  function answer(accept: boolean) {
    const [next, ...rest] = waiting;
    if (!next) return;
    const game = next.game ?? reader;
    choose(rest);
    if (accept) inbox = inbox.then(() => open({ ...next, game })).catch(showFailure);
    else discard(next.source);
  }

  function showFailure(e: unknown) { exit.error = String(e); }

  function receive(startup = false) {
    const target = tabs.current;
    const changed = () => !startup && (tabs.current !== target || target?.view?.draft
      || tabs.overlay || target?.blocked || exit.busy || !!exit.question);
    const deferred = changed();
    inbox = inbox.then(async () => {
      const batch = await documents.takeOpenRequests();
      if (!batch.length && startup && !tabs.current && !installed.length && nativeGames().length) tabs.add();
      for (const request of batch) {
        if (disposed) { discard(request.source); continue; }
        const other = !startup && request.game && request.game !== tabs.selected?.game;
        if ((request.source && !request.game) || deferred || changed() || other || waiting.length) {
          if (waiting.length) waiting = [...waiting, request];
          else choose([request]);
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
        if (revision !== null) tabs.editor(game)?.mounted?.changed(revision);
        void refreshTabs().catch(e => { if (!exit.busy) exit.error = String(e); });
      }, error => {
        if (error) showFailure(error);
        if (accepting) receive();
      });
      if (disposed) return stop();
      tabs.mount(installed);
      if (!tabs.current && documentReaders().length === 1)
        tabs.current = tabs.panes[0] ?? null;
      mode = "ready";
      // Discovering a game does not load its editor or data. A file request
      // also uses openEditor, which waits for the renderer to attach.
      if (tabs.current?.editor) await tabs.openEditor(tabs.current);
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

  const current = $derived(tabs.current);
  const pages = $derived(tabs.pages);
  let nav = $state<HTMLElement>();
  $effect(() => {
    void tabs.current;
    void pages.find(page => page.selected)?.key;
    // A long document list may scroll horizontally on narrow screens.
    nav?.querySelector('[aria-current="page"]')?.scrollIntoView({ block:"nearest", inline:"nearest" });
  });

  onMount(() => { void start(); });
</script>

<svelte:window onkeydown={event => tabs.keydown(event)} />

<div class="desk" inert={exit.busy}>
  {#if pages.length}
    <div class="strip">
      <nav aria-label="已打开的文档" bind:this={nav}>
        {#each pages as page (page.key)}
          <button class="tab" aria-current={page.selected ? "page" : undefined}
            title={page.title} onclick={page.select}>
            <small>{installedGame(page.game)?.label ?? page.game}</small>
            <span>{page.title}</span>
            {#if page.busy}<small aria-label="处理中">…</small>{/if}
            {#if page.modified}<small class="dirty" aria-label="有修改">●</small>{/if}
          </button>
        {/each}
      </nav>
      {#if documentReaders().length}
        <button class="new" aria-label="打开游戏文档" title="在新标签打开游戏文档" onclick={() => tabs.add()}>＋<span>打开文档</span></button>
      {/if}
      {#if current}
        <div class="actions" role="group" aria-label="当前文档操作">
          <button aria-label="撤销" title={`撤销 ${current.view?.undoLabel ?? ""} (Ctrl+Z)`}
            disabled={!tabs.canHistory("undo")} onclick={() => tabs.history("undo")}>↶</button>
          <button aria-label="重做" title={`重做 ${current.view?.redoLabel ?? ""} (Ctrl+Shift+Z)`}
            disabled={!tabs.canHistory("redo")} onclick={() => tabs.history("redo")}>↷</button>
          <button title={current.ticket?.file && !current.ticket.file.protected ? `保存到 ${current.ticket.file.name} (Ctrl+S)` : "保存 (Ctrl+S)"} disabled={!current.canSave} onclick={() => tabs.save()}>保存</button>
          <button title="另存为 (Ctrl+Shift+S)" disabled={!current.canSave} onclick={() => tabs.save(true)}>另存为…</button>
          <button aria-label="关闭文档" title="关闭文档 (Ctrl+W)" disabled={current.blocked || (!!current.editor && !current.ticket)}
            onclick={() => tabs.requestClose()}>×</button>
        </div>
      {/if}
      <WindowMenu {tools} editor={current?.view?.menu} />
    </div>
  {/if}
  {@render children?.()}
  {#if waiting.length}
    {@const next = waiting[0]}
    <div class="inbox">
      <span role="status" title={next.source?.name}>
        收到 {waiting.length} 个打开请求 · {next.source?.name ?? "新标签页"}
      </span>
      {#if next.game}
        <span>{installedGame(next.game)?.label ?? next.game}</span>
      {:else}
        <select aria-label="选择文档加载器" bind:value={reader}>
          {#each documentReaders() as game (game.id)}
            <option value={game.id}>{game.label}</option>
          {/each}
        </select>
      {/if}
      <button class="btn primary" disabled={!reader} onclick={() => answer(true)}>打开文档</button>
      <button class="btn" onclick={() => answer(false)}>忽略打开请求</button>
    </div>
  {/if}
  {#if exit.error}
    <div role="alert">{exit.error} <button class="btn" onclick={() => (exit.error = "")}>知道了</button></div>
  {/if}

  {#each tabs.panes as pane (pane.key)}
    <div class="page" hidden={current !== pane} inert={current !== pane || pane.saving}>
      {#if pane.editor}
        {#if pane.component}<pane.component tab={pane} />{/if}
      {:else}
        <GameDocument tab={pane} />
      {/if}
    </div>
  {/each}
  {#if !current}
    <main>
      <h1>切向量化</h1>
      {#if mode === "loading"}
        <p role="status">正在连接宿主…</p>
      {:else if mode === "error"}
        <p role="alert">{error}</p>
        <button class="btn" onclick={start}>重试连接</button>
      {:else if documentReaders().length}
        <p>选择加载器，可以同时打开多份文档。</p>
        <div class="games">
          {#each documentReaders() as game (game.id)}
            <button class="btn" onclick={() => open({game: game.id, source: null}).catch(showFailure)}>{game.label}</button>
          {/each}
        </div>
        <button class="btn primary" onclick={() => tabs.add()}>打开游戏文档</button>
      {:else}
        <p role="status">当前没有可打开独立文档的游戏。请检查宿主的游戏配置。</p>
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
      {#if request.pane.canSave}
        <button class="btn primary" onclick={() => tabs.confirm(true)}>保存并关闭</button>
      {/if}
      <button class="btn danger" onclick={() => tabs.confirm(false)}>{request.tab && !request.replace ? "不保存关闭" : "放弃修改"}</button>
    </footer>
  </dialog>
{/if}

{#if exit.question}
  {@const question = exit.question}
  <dialog class="confirm" aria-label={question.updating ? "确认更新" : "确认退出"} use:show
    oncancel={e => { e.preventDefault(); question.answer(false); }}>
    <h3>{question.updating ? "放弃修改并安装更新？" : "放弃修改并关闭窗口？"}</h3>
    <p>以下内容有未保存的修改或未应用的草稿。要保留这些内容，请先继续编辑，保存文档或下载副本。</p>
    <ul>{#each question.unsaved as title}<li>{title}</li>{/each}</ul>
    <footer>
      <button class="btn primary" onclick={() => question.answer(false)}>继续编辑</button>
      <button class="btn" onclick={() => question.answer(true)}>{question.updating ? "放弃并更新" : "放弃并退出"}</button>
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
  .games { display: grid; gap: 8px; margin-bottom: 16px; }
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
    .new span, .tab small:first-child { display: none; }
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
