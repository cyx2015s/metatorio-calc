<script lang="ts">
  import { onMount, type Snippet } from "svelte";
  import { documents, loadGames, nativeGames } from "./session.svelte";
  import { WindowExit } from "./exit.svelte";
  import { DocumentTabs } from "./tabs.svelte";
  import GameDocument from "./GameDocument.svelte";

  let { children, workspace, workspaceNotice }: {
    children?: Snippet;
    workspace?: () => Promise<boolean>;
    workspaceNotice?: Snippet<[DocumentTabs]>;
  } = $props();
  const exit = new WindowExit();
  const tabs = new DocumentTabs();
  let mode = $state<"loading" | "workspace" | "independent" | "error">("loading");
  let error = $state("");

  async function start() {
    mode = "loading";
    try {
      await exit.connect();
      // Only the mounted project editor subscribes to workspace events.
      // Both configurations use the very same document tabs and controls.
      if (children && workspace && await workspace()) {
        mode = "workspace";
        return;
      }
      await loadGames();
      const initial = await documents.takeInitialGame();
      if (initial && !nativeGames().some(g => g.id === initial.game)) {
        throw new Error(`启动文档指定的加载器 ${initial.game} 不可用`);
      }
      if (nativeGames().length) tabs.add(initial);
      mode = "independent";
    } catch (e) {
      error = String(e);
      mode = "error";
    }
  }

  function show(dialog: HTMLDialogElement) {
    dialog.showModal();
    return { destroy: () => dialog.close() };
  }

  function onKey(event: KeyboardEvent) {
    tabs.current?.pane?.keydown(event);
  }

  let nav = $state<HTMLElement>();
  $effect(() => {
    void tabs.current;
    // A long document list may scroll horizontally on narrow screens.
    nav?.querySelector('[aria-current="page"]')?.scrollIntoView({ block:"nearest", inline:"nearest" });
  });

  onMount(() => { void start(); });
</script>

<svelte:window onkeydown={onKey} />

<div class="desk" inert={exit.busy}>
  {#if tabs.items.length}
    <nav aria-label="已打开的文档" bind:this={nav}>
      {#if mode === "workspace"}
        <button class="tab" aria-current={!tabs.current ? "page" : undefined}
          onclick={() => (tabs.current = null)}>项目工作区</button>
      {/if}
      {#each tabs.items as tab (tab.id)}
        {@const pane = tab.pane}
        <button class="tab" aria-current={tab === tabs.current ? "page" : undefined}
          title={pane?.title} onclick={() => (tabs.current = tab)}>
          <span>{pane?.title || "文档"}</span>
          {#if pane?.busy}<small aria-label="处理中">…</small>{/if}
          {#if pane?.modified}<small aria-label="有修改">●</small>{/if}
        </button>
      {/each}
      <button class="new" title="在新标签打开游戏文档" onclick={() => tabs.add()}>＋ 打开文档</button>
    </nav>
  {/if}
  {#if exit.error}
    <div role="alert">{exit.error} <button class="btn" onclick={() => (exit.error = "")}>知道了</button></div>
  {/if}

  {#if mode === "workspace" && children}
    {@render workspaceNotice?.(tabs)}
    <div class="page" hidden={!!tabs.current} inert={!!tabs.current}>
      {@render children()}
    </div>
  {:else if !tabs.items.length}
    <main>
      <h1>切向量化</h1>
      {#if mode === "loading"}
        <p role="status">正在连接宿主…</p>
      {:else if mode === "error"}
        <p role="alert">{error}</p>
        <button class="btn" onclick={start}>重试连接</button>
      {:else if nativeGames().length}
        <p>选择加载器，可以同时打开多份文档。</p>
        <div class="games">
          {#each nativeGames() as game (game.id)}
            <button class="btn" onclick={() => tabs.add({game: game.id, source: null})}>{game.label}</button>
          {/each}
        </div>
        <button class="btn primary" onclick={() => tabs.add()}>打开游戏文档</button>
      {:else}
        <p role="status">当前没有可打开独立文档的游戏。请检查宿主的游戏配置。</p>
      {/if}
    </main>
  {/if}
  {#each tabs.items as tab (tab.id)}
    <div class="page" hidden={tab !== tabs.current} inert={tab !== tabs.current}>
      <GameDocument {tab} />
    </div>
  {/each}
</div>

{#if exit.question}
  {@const question = exit.question}
  <dialog class="confirm" aria-label={question.updating ? "确认更新" : "确认退出"} use:show
    oncancel={e => { e.preventDefault(); question.answer(false); }}>
    <h3>{question.updating ? "放弃修改并安装更新？" : "放弃修改并关闭窗口？"}</h3>
    <p>以下内容有未保存的修改或未应用的草稿。要保留这些内容，请先继续编辑，保存项目或下载副本。</p>
    <ul>{#each question.unsaved as title}<li>{title}</li>{/each}</ul>
    <footer>
      <button class="btn primary" onclick={() => question.answer(false)}>继续编辑</button>
      <button class="btn" onclick={() => question.answer(true)}>{question.updating ? "放弃并更新" : "放弃并退出"}</button>
    </footer>
  </dialog>
{/if}

<style>
  .desk { height: 100dvh; display: flex; flex-direction: column; overflow: hidden; }
  .page { flex: 1; min-height: 0; min-width: 0; }
  main { width: min(36rem, 100%); margin: 0 auto; padding: 12vh 24px 24px; overflow: auto; overflow-wrap: anywhere; }
  .games { display: grid; gap: 8px; margin-bottom: 16px; }
  nav { display: flex; flex: 0 0 auto; overflow-x: auto; scroll-padding-right: 112px; scrollbar-width: thin;
    border-bottom: 1px solid var(--line); padding: 0 8px; background: var(--bg); }
  nav button { display: inline-flex; gap: 7px; align-items: center; justify-content: center;
    height: 36px; padding-inline: 14px; max-width: min(270px, 47vw); flex: none;
    color: var(--muted); border: 0; background: transparent; cursor: pointer; white-space: nowrap; }
  .tab { border-inline-end: 1px solid var(--line); }
  .tab span { overflow: hidden; text-overflow: ellipsis; }
  .tab small { color: var(--warn); }
  nav button:hover { color: var(--text); background: var(--card-hover); }
  nav button:focus-visible { outline-offset: -2px; }
  nav [aria-current] { color: var(--text); box-shadow: inset 0 -2px var(--accent); background: var(--panel); }
  .new { position: sticky; right: 0; background: var(--bg); color: var(--accent); }
  [role="alert"] { color: var(--warn); }
  .confirm { width: min(410px, 84vw); padding: 20px; color: var(--text); background: var(--panel);
    border: 1px solid var(--line-strong); border-radius: 12px; overflow-wrap: anywhere; }
  .confirm::backdrop { background: var(--backdrop); }
  .confirm h3 { margin: 0; }
  .confirm ul { max-height: 32vh; overflow-y: auto; }
  footer { display: flex; gap: 10px; justify-content: end; }
</style>
