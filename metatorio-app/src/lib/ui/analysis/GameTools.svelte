<script lang="ts">
  import { onDestroy } from "svelte";
  import { cancelAnalysis, closeGameDocument, openGameDocument, queryGameDocument } from "$lib/runtime/client";
  import { nativeGames } from "$lib/runtime/games.svelte";
  import { createBackdropClose } from "../modal-backdrop";
  import { downloadFile } from "../download";
  import { decodeExtension } from "../input";
  import GameArguments from "./GameArguments.svelte";

  let { close }: { close: () => void } = $props();
  const backdrop = createBackdropClose(() => close());
  const games = nativeGames();
  let gameId = $state(games[0]?.id ?? "");
  const game = $derived(games.find(item => item.id === gameId));
  const operations = $derived(game?.capabilities.filter(item => item.input_schema !== null) ?? []);
  let operation = $state("");
  const service = $derived(operations.find(item => item.id === operation));
  let provider = $state("");
  const implementation = $derived(service?.providers.find(p => p.id === (provider || service.default_provider)));
  const unavailable = $derived(service?.unavailable ||
    (service && !implementation ? "请指定一个可用的实现" : ""));
  let picker = $state<HTMLInputElement>();
  let selection = $state<GameArguments>();
  let argumentsForm = $state<GameArguments>();
  let source = $state("");
  let filename = $state("");
  let ticket = $state.raw<Awaited<ReturnType<typeof openGameDocument>>>(null);
  let job = $state("");
  let phase = $state<"reading" | "opening" | "running" | null>(null);
  let error = $state("");
  let response = $state("");
  const previewLimit = 80_000;

  function show(dialog: HTMLDialogElement) {
    dialog.showModal();
    return { destroy: () => dialog.close() };
  }

  function clearResult() {
    response = error = "";
  }

  function stop() {
    const id = job;
    job = "";
    if (id && phase !== "reading") void cancelAnalysis(id).catch(() => {});
    phase = null;
  }

  function release() {
    stop();
    if (ticket) void closeGameDocument(ticket.session).catch(() => {});
    ticket = null;
    clearResult();
  }

  onDestroy(release);

  function chooseOperation(id: string) {
    clearResult();
    operation = id;
    provider = "";
  }

  function chooseGame(id: string) {
    release();
    chooseOperation("");
    gameId = id;
  }

  async function run(kind: NonNullable<typeof phase>, task: (id: string) => Promise<void>) {
    if (job) return;
    clearResult();
    const id = job = crypto.randomUUID();
    phase = kind;
    try { await task(id); }
    catch (e) { if (job === id) error = String(e); }
    finally {
      if (job === id) {
        job = "";
        phase = null;
      }
    }
  }

  function read(file: File | undefined) {
    if (picker) picker.value = "";
    if (!file) return;
    void run("reading", async id => {
      const text = decodeExtension(await file.arrayBuffer());
      if (job !== id) return;
      source = text;
      filename = file.name;
    });
  }

  function open() {
    void run("opening", async id => {
      if (!selection) throw new Error("读取范围尚未就绪");
      const current = await openGameDocument(id, gameId, source, selection.argumentText());
      if (job === id) ticket = current;
      else if (current) await closeGameDocument(current.session);
    });
  }

  function evaluate() {
    if (!ticket || unavailable) return;
    const session = ticket.session;
    void run("running", async id => {
      if (!argumentsForm) throw new Error("运行参数尚未就绪");
      const result = await queryGameDocument(id, session, operation || null, provider || null, argumentsForm.argumentText());
      if (job === id && ticket?.session === session) response = result;
    });
  }
</script>

<dialog aria-label="游戏工具" use:show {...backdrop} oncancel={e => { e.preventDefault(); close(); }}>
  <div class="tools">
    <header>
      <h2>游戏工具</h2>
      <span>独立文档 · 只读</span>
      <button class="btn ghost" aria-label="关闭游戏工具" onclick={close}>×</button>
    </header>
    {#if game?.document}
      <div class="columns">
        <div class="setup">
          <label>游戏加载器
            <select value={gameId} disabled={!!phase || !!ticket} onchange={e => chooseGame(e.currentTarget.value)}>
              {#each games as item (item.id)}
                <option value={item.id}>{item.label} · {item.id}</option>
              {/each}
            </select>
          </label>
          <p>{game.description}</p>
          {#if !ticket}
            <div class="bar">
              <input hidden type="file" aria-label="选择原生文档" bind:this={picker} onchange={e => read(e.currentTarget.files?.[0])} />
              <button class="btn" disabled={!!phase} onclick={() => picker?.click()}>{filename ? "更换文件…" : "选择文档…"}</button>
              {#if filename}
                <button class="btn ghost" disabled={!!phase} onclick={() => { filename = source = ""; clearResult(); }}>移除文件</button>
              {/if}
            </div>
            {#if filename}
              <strong>{filename}</strong>
            {:else}
              <label>或粘贴游戏文档
                <textarea disabled={!!phase} rows="8" spellcheck="false" value={source}
                  oninput={e => { source = e.currentTarget.value; clearResult(); }}></textarea>
              </label>
            {/if}
            {#key gameId}
              <GameArguments bind:this={selection} schema={game.document.selection_schema}
                label="读取范围" changed={clearResult} disabled={!!phase} />
            {/key}
            {#if game.document.data}
              <p>打开时还需选择{game.document.data}。文件只在本机读取。</p>
            {/if}
            <button class="btn primary" disabled={!!phase} onclick={open}>
              {game.document.data ? "选择配套数据并打开…" : "打开文档"}
            </button>
          {:else}
            <div class="bar files">
              <strong>{filename || "粘贴的文档"}{ticket.data_name ? " + " + ticket.data_name : ""}</strong>
              <button class="btn" onclick={release}>更换文档或范围</button>
            </div>
            <label>运行功能
              <select value={operation} disabled={!!phase} onchange={e => chooseOperation(e.currentTarget.value)}>
                <option value="">基础求解</option>
                {#each operations as item (item.id)}
                  <option value={item.id}>{item.label + (item.unavailable ? "（未启用）" : "")}</option>
                {/each}
              </select>
            </label>
            {#if service}
              <p>{service.description}</p>
              {#if !service.unavailable}
                <label>功能实现
                  <select value={provider} disabled={!!phase} onchange={e => { provider = e.currentTarget.value; clearResult(); }}>
                    <option value="">{service.default_provider ? "默认 · " + service.default_provider : "请选择…"}</option>
                    {#each service.providers as item (item.id)}
                      <option value={item.id}>{item.label} · {item.id}</option>
                    {/each}
                  </select>
                </label>
                {#if implementation}<p>{implementation.description}</p>{/if}
              {/if}
            {/if}
            {#if unavailable}
              <p class="notice">{unavailable}</p>
            {:else}
              {#key operation}
                <GameArguments bind:this={argumentsForm} schema={service?.input_schema ?? game.document.solve_schema}
                  label="运行参数" changed={clearResult} disabled={!!phase} />
              {/key}
            {/if}
            <button class="btn primary" disabled={!!phase || !!unavailable} onclick={evaluate}>
              运行{service?.label ?? "基础求解"}
            </button>
          {/if}
          {#if phase}
            <div class="bar">
              <span role="status">{phase === "reading" ? "正在读取文件…" : phase === "opening" ? "正在打开文档…" : "正在计算…"}</span>
              <button class="btn" onclick={stop}>取消任务</button>
            </div>
          {/if}
          {#if error}<div role="alert">{error}</div>{/if}
        </div>
        <div class="output">
          <div class="bar">
            <h3>{ticket ? "运行结果" : "可用功能"}</h3>
            {#if response}
              <button class="btn" onclick={() => downloadFile(response, gameId + "-" + (operation || "solve") + ".json")}>
                下载完整 JSON
              </button>
            {/if}
          </div>
          {#if response}
            {#if response.length > previewLimit}<p>这里只显示开头部分，下载可查看完整结果。</p>{/if}
            <textarea aria-label="原始运行结果" spellcheck="false" readonly value={response.slice(0, previewLimit)}></textarea>
          {:else if ticket}
            <p>选择功能和参数后运行。可以复用已打开的文档比较不同实现，当前项目不会改变。</p>
          {:else}
            <h4>基础求解</h4>
            <p>使用加载器自己的数据和约束。结果可以下载为 JSON。</p>
            {#each operations as item (item.id)}
              <h4>{item.label}</h4>
              <p>{item.unavailable ?? item.description}</p>
            {/each}
            {#if game.capabilities.some(item => item.input_schema === null)}
              <details>
                <summary>由其他功能调用的扩展</summary>
                {#each game.capabilities.filter(item => item.input_schema === null) as item (item.id)}
                  <h4>{item.label}</h4>
                  <p>{item.unavailable ?? item.description}</p>
                {/each}
              </details>
            {/if}
          {/if}
        </div>
      </div>
    {:else}
      <p>没有可用的游戏文档加载器。</p>
    {/if}
  </div>
</dialog>

<style>
  dialog { width: min(980px, 94vw); padding: 0; color: var(--text); background: var(--panel);
    border: 1px solid var(--line-strong); border-radius: 12px; }
  dialog::backdrop { background: rgb(0 0 0 / 48%); }
  .tools { display: flex; flex-direction: column; height: min(740px, 88vh); }
  header, .bar { display: flex; align-items: center; gap: 10px; }
  header { border-bottom: 1px solid var(--line); padding: 12px 18px; }
  header .btn { margin-inline-start: auto; }
  h2, h3, h4, p { margin: 0; }
  h2 { font-size: 18px; }
  h3 { font-size: 16px; }
  h4 { margin-top: 14px; }
  p, summary, header span { color: var(--muted); font-size: 13px; line-height: 1.55; }
  summary { cursor: pointer; margin-top: 16px; }
  .columns { flex: 1; min-height: 0; display: grid; grid-template-columns: minmax(300px, 2fr) minmax(0, 3fr); }
  .setup, .output { display: flex; flex-direction: column; padding: 18px; gap: 10px;
    min-height: 0; overflow: auto; overflow-wrap: anywhere; }
  .setup { border-right: 1px solid var(--line); }
  .output { background: var(--panel-elev); }
  .bar { flex-wrap: wrap; justify-content: space-between; }
  .bar h3 { margin: 0; }
  label { display: grid; gap: 5px; font-weight: 500; font-size: 13px; }
  textarea, select { width: 100%; min-width: 0; box-sizing: border-box; }
  textarea { font: 12px/1.55 var(--mono); resize: vertical; color: var(--text); background: var(--input-bg);
    padding: 10px; border: 1px solid var(--line); border-radius: 6px; }
  .output textarea { flex: 1; resize: none; min-height: 230px; }
  [role="alert"], .notice { white-space: pre-wrap; color: var(--warn); }
  .files { padding-block: 10px; border-block: 1px solid var(--line); }
  @media (max-width: 740px) {
    .columns { display: block; overflow-y: auto; }
    .setup { border-right: none; }
    .output { min-height: 280px; }
  }
</style>
