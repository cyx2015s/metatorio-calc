<script lang="ts">
  import { onDestroy, untrack } from "svelte";
  import { documentTabs, type DocumentTab } from "./tabs.svelte";
  import type { GameDocumentEdit, GameQuery, Value } from "$lib/runtime/game-bindings";
  import { documents, nativeGames } from "./session.svelte";
  import { downloadFile } from "$lib/ui/download";
  import { decodeExtension } from "$lib/ui/input";
  import GameArguments from "./GameArguments.svelte";
  import GameReport from "./GameReport.svelte";

  let { tab }: { tab: DocumentTab } = $props();
  const tabs = documentTabs();
  const initial = untrack(() => tab.initial);
  const close = () => tabs.close(tab);
  const { cancelAnalysis, closeGameDocument, openGameDocument, queryGameDocument, editGameDocument, saveGameDocument } = documents;
  const games = nativeGames();
  // Launch parameters only initialize this tab. Neither a retry nor a
  // picker cancellation may overwrite a user's subsequent file selection.
  let gameId = $state(untrack(() => initial?.game ?? games[0]?.id ?? ""));
  const game = $derived(games.find(item => item.id === gameId));
  const operations = $derived(game?.capabilities.filter(item => item.input_schema !== null) ?? []);
  let operation = $state("");
  const service = $derived(operations.find(item => item.id === operation));
  let provider = $state("");
  // Discovery lists all installed providers. Only additive capabilities
  // restrict explicit requests to the currently enabled contributors.
  const providers = $derived.by(() => {
    if (!service || service.unavailable) return [];
    if (service.contributors == null) return service.providers;
    const active = new Set(service.contributors);
    return service.providers.filter(p => active.has(p.id));
  });
  const preferred = $derived(providers.find(p => p.id === service?.default_provider));
  const implementation = $derived(provider ? providers.find(p => p.id === provider) : preferred);
  const unavailable = $derived(service?.unavailable ||
    (service && !providers.length ? "没有启用的实现" : service && !implementation ? "请指定一个可用的实现" : ""));
  let picker = $state<HTMLInputElement>();
  let selection = $state<GameArguments>();
  let argumentsForm = $state<GameArguments>();
  let source = $state(untrack(() => initial?.source?.document ?? ""));
  let filename = $state(untrack(() => initial?.source?.name ?? ""));
  let directory = $state(false);
  // Opening a starter leaves the user's file or pasted input untouched.
  let openedExample = $state(false);
  let ticket = $state.raw<Awaited<ReturnType<typeof openGameDocument>>>(null);
  let job = $state("");
  let phase = $state<"reading" | "opening" | "running" | "writing" | "saving" | null>(null);
  let editor = $state<GameArguments>();
  let form = $state.raw<Value>();
  let pending = $state(false);
  let proposal = $state.raw<(() => void) | null>(null);
  let proposalText = $state("");
  let feedback = $state("");
  let copy = $state.raw<Awaited<ReturnType<typeof saveGameDocument>> | null>(null);
  let cancelling = $state(false);
  const writable = $derived(!!game?.document?.writable);
  const editable = $derived(operations.some(item => item.write && !item.unavailable));
  const showHistory = $derived(editable || ticket?.can_undo || ticket?.can_redo);
  const writing = $derived(phase === "writing");
  let error = $state("");
  type Result = {session: string; reply: GameQuery};
  let response = $state.raw<Result | null>(null);

  function show(dialog: HTMLDialogElement) {
    dialog.showModal();
    return { destroy: () => dialog.close() };
  }

  function clearResult() {
    response = null;
    error = feedback = "";
    copy = null;
  }

  function stop() {
    const id = job;
    if (id && phase !== "reading") void cancelAnalysis(id).catch(() => {});
    // The commit may have won the race. Always consume the receipt so
    // the next interaction has the actual ticket.
    if (writing) { cancelling = true; return; }
    job = "";
    phase = null;
  }

  function leave(action: () => void, dropDocument = true) {
    if (writing || tabs.exiting || proposal) return;
    if (pending || (dropDocument && ticket?.modified)) {
      proposalText = dropDocument && ticket?.modified
        ? "修改只保留在这个窗口。离开会丢弃当前副本和历史，请先下载需要保留的内容。"
        : "这份表单有尚未应用的修改。";
      proposal = action;
    } else action();
  }

  function forgetForm() {
    form = undefined;
    pending = false;
  }

  function release() {
    stop();
    void tabs.release(tab).catch(() => {});
    if (ticket) void closeGameDocument(ticket.session).catch(() => {});
    ticket = null;
    openedExample = false;
    forgetForm();
    clearResult();
  }

  function keydown(event: KeyboardEvent) {
    if (event.isComposing || proposal || tabs.confirmingExit || tabs.exiting || event.defaultPrevented) return;
    if (event.key === "Escape" && !event.repeat) {
      event.preventDefault();
      leave(close);
      return;
    }
    if (!(event.ctrlKey || event.metaKey) || event.altKey) return;
    const key = event.key.toLowerCase();
    if (key === "s") {
      event.preventDefault();
      if (ticket && writable && !phase && !pending && !event.repeat) prepareCopy();
      return;
    }
    // Give text inputs their native history and IME behaviour.
    if (event.target instanceof HTMLElement &&
      (event.target.isContentEditable || event.target.matches("input, textarea, select"))) return;
    if (key !== "z" && key !== "y") return;
    event.preventDefault();
    if (!ticket || phase || event.repeat) return;
    const redo = key === "y" || event.shiftKey;
    if (redo ? ticket.can_redo : ticket.can_undo) {
      leave(() => write({ kind: redo ? "redo" : "undo" }), false);
    }
  }

  untrack(() => {
    tab.pane = {
      get title() { return filename && !openedExample ? filename : game?.label ?? gameId; },
      get modified() { return pending || !!ticket?.modified; },
      get busy() { return !!phase; },
      get writing() { return writing; },
      get confirming() { return !!proposal; },
      stop, keydown, showError(message) { error = message; },
    };
  });

  function acceptLeave() {
    const action = proposal;
    proposal = null;
    forgetForm();
    action?.();
  }

  onDestroy(() => { tab.pane = null; release(); });

  function chooseOperation(id: string) {
    clearResult();
    operation = id;
    chooseProvider("");
  }

  function chooseProvider(id: string) {
    clearResult();
    forgetForm();
    provider = id;
    if (ticket && service?.write === "editor" && !unavailable) void run("running", loadForm);
  }

  function chooseGame(id: string) {
    release();
    chooseOperation("");
    directory = false;
    gameId = id;
  }

  async function run(kind: NonNullable<typeof phase>, task: (id: string) => Promise<void>) {
    if (job) return;
    clearResult();
    const id = job = crypto.randomUUID();
    phase = kind;
    cancelling = false;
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

  function open(example = false) {
    const input = example ? game?.document?.example : source;
    if (input == null) return;
    void run("opening", async id => {
      if (!selection) throw new Error("读取范围尚未就绪");
      const current = await openGameDocument(id, gameId, input, selection.argumentText(), directory);
      if (job === id) {
        ticket = current;
        openedExample = !!current && example;
        if (ticket && service?.write === "editor" && !unavailable) await loadForm(id);
      } else if (current) await closeGameDocument(current.session);
    });
  }

  async function loadForm(id: string) {
    if (!ticket || service?.write !== "editor" || unavailable) return;
    const session = ticket.session;
    const reply = await queryGameDocument(id, session, service.id, provider || null, "{}");
    if (job !== id || ticket?.session !== session) return;
    await tabs.protect(tab);
    if (job === id && ticket?.session === session) {
      // Only the form schema enters JS. Native documents and actual edits
      // stay text, including decimal strings and file identifiers.
      form = JSON.parse(reply.raw).result;
    }
  }

  function write(edit: GameDocumentEdit, origin?: Result) {
    if (!ticket) return;
    if (origin && (origin !== response || origin.session !== ticket.session || pending)) return;
    const session = ticket.session;
    void run("writing", async id => {
      // A result can offer an edit before a form has ever been opened.
      await tabs.protect(tab);
      // Until the close guard is ready there is no host job to cancel.
      if (cancelling || ticket?.session !== session || job !== id) return;
      const next = await editGameDocument(id, session, edit);
      if (ticket?.session !== session) {
        await closeGameDocument(next.session);
        return;
      }
      ticket = next;
      feedback = next.session === session ? "参数没有变化" :
        edit.kind === "undo" ? "已撤销" : edit.kind === "redo" ? "已重做" : "已应用修改";
      forgetForm();
      await loadForm(id);
    });
  }

  function apply() {
    if (!editor || unavailable || service?.write !== "editor") return;
    try { write({ kind: "apply", capability: service.id, provider: provider || null, input: editor.argumentText() }); }
    catch (e) { error = String(e); }
  }

  function prepareCopy() {
    if (!ticket || !writable) return;
    const session = ticket.session;
    void run("saving", async id => {
      const result = await saveGameDocument(id, session);
      if (job !== id || ticket?.session !== session) return;
      copy = result;
      if (!copy.warnings.length) downloadCopy();
    });
  }

  function downloadCopy() {
    if (!copy || !writable) return;
    const original = openedExample ? "" : filename;
    const suffix = original.lastIndexOf(".");
    const name = suffix > 0 ? original.slice(0, suffix) + "-copy" + original.slice(suffix) : (original || gameId) + "-copy.txt";
    downloadFile(copy.document, name, "application/octet-stream");
    feedback = "已请求下载 " + name;
  }

  function selectValue(menu: HTMLSelectElement, current: string, action: (value: string) => void) {
    const next = menu.value;
    if (!pending) { action(next); return; }
    menu.value = current;
    leave(() => action(next), false);
  }

  function evaluate() {
    if (!ticket || unavailable) return;
    const session = ticket.session;
    void run("running", async id => {
      if (!argumentsForm) throw new Error("运行参数尚未就绪");
      const result = await queryGameDocument(id, session, operation || null, provider || null, argumentsForm.argumentText());
      if (job === id && ticket?.session === session) response = {session, reply: result};
    });
  }
</script>

<section class="document" aria-label="游戏文档">
  <div class="tools">
    <header>
      <h2>{game?.label ?? "游戏文档"}</h2>
      <span>{pending ? "待应用" : ticket?.modified ? "已修改" : editable ? "可编辑" : writable ? "可下载副本" : "只读"}</span>
      <button class="btn ghost" aria-label="关闭文档" title="关闭此文档（Esc）" disabled={writing} onclick={() => leave(close)}>×</button>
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
            {#if game.document.data && game.document.data_directory}
              <fieldset disabled={!!phase}>
                <legend>配套数据 · 仅在本机读取</legend>
                <label><input type="radio" bind:group={directory} value={false} />文件 · {game.document.data}</label>
                <label><input type="radio" bind:group={directory} value={true} />目录 · {game.document.data_directory}</label>
              </fieldset>
            {:else if game.document.data}
              <p>打开时还需选择{game.document.data}。文件只在本机读取。</p>
            {/if}
            <div class="bar open">
              <button class="btn primary" disabled={!!phase} onclick={() => open()}>
                {directory ? "选择目录并打开…" : game.document.data ? "选择配套数据并打开…" : "打开文档"}
              </button>
              {#if game.document.example != null}
                <button class="btn" disabled={!!phase} onclick={() => open(true)}>打开示例</button>
              {/if}
            </div>
          {:else}
            <div class="bar files">
              <strong>{openedExample ? "示例文档" : filename || "粘贴的文档"}{ticket.data_name ? " + " + ticket.data_name : ""}</strong>
              <button class="btn" disabled={writing} onclick={() => leave(release)}>更换文档或范围</button>
            </div>
            {#if ticket.warnings.length}
              <div class="notice" role="alert">{ticket.warnings.join("\n")}</div>
            {/if}
            {#if showHistory || writable}
              <div class="bar edits">
                {#if showHistory}
                  <button class="btn" disabled={!!phase || !ticket.can_undo}
                    onclick={() => leave(() => write({kind: "undo"}), false)}>撤销</button>
                  <button class="btn" disabled={!!phase || !ticket.can_redo}
                    onclick={() => leave(() => write({kind: "redo"}), false)}>重做</button>
                {/if}
                {#if writable}
                  <button class="btn" disabled={!!phase || pending} onclick={prepareCopy}>下载文档副本</button>
                {/if}
              </div>
            {/if}
            {#if writable && pending}<p>请先应用修改，再下载文档。</p>{/if}
            {#if writable && copy}
              {#if copy.warnings.length}
                <button class="btn" onclick={downloadCopy}>了解变更并下载副本</button>
              {/if}
              {#if copy.selection !== "{}"}
                <details><summary>重新打开副本时的读取范围</summary><code>{copy.selection}</code></details>
              {/if}
            {/if}
            {#if feedback}<p role="status">{feedback}</p>{/if}
            <label>运行功能
              <select value={operation} disabled={!!phase} onchange={e => selectValue(e.currentTarget, operation, chooseOperation)}>
                <option value="">基础求解</option>
                {#each operations as item (item.id)}
                  <option value={item.id}>{item.label + (item.unavailable ? "（未启用）" : "")}</option>
                {/each}
              </select>
            </label>
            {#if service}
              <p>{service.description}</p>
              {#if providers.length}
                <label>功能实现
                  <select value={provider} disabled={!!phase} onchange={e => selectValue(e.currentTarget, provider, chooseProvider)}>
                    <option value="">{preferred ? "默认 · " + preferred.id : "请选择…"}</option>
                    {#each providers as item (item.id)}
                      <option value={item.id}>{item.label} · {item.id}</option>
                    {/each}
                  </select>
                </label>
                {#if implementation}<p>{implementation.description}</p>{/if}
              {/if}
            {/if}
            {#if unavailable}
              <p class="notice">{unavailable}</p>
              {#if service && service.write !== "editor"}
                <button class="btn primary" disabled>运行{service.label}</button>
              {/if}
            {:else if service?.write === "editor"}
              <p>修改只应用于当前副本。切换到基础求解或其他功能即可检查修改后的结果。</p>
              {#if form === undefined && !phase}
                <button class="btn" onclick={() => run("running", loadForm)}>读取编辑表单</button>
              {/if}
            {:else}
              {#key operation}
                <GameArguments bind:this={argumentsForm} schema={service?.input_schema ?? game.document.solve_schema}
                  label="运行参数" changed={clearResult} disabled={!!phase} />
              {/key}
              <button class="btn primary" disabled={!!phase} onclick={evaluate}>
                运行{service?.label ?? "基础求解"}
              </button>
            {/if}
          {/if}
          {#if phase}
            <div class="bar">
              <span role="status">{phase === "reading" ? "正在读取文件…" : phase === "opening" ? "正在打开文档…" :
                phase === "writing" ? "正在应用修改…" : phase === "saving" ? "正在生成文档…" : "正在计算…"}</span>
              <button class="btn" disabled={cancelling} onclick={stop}>{cancelling ? "正在取消…" : "取消任务"}</button>
            </div>
          {/if}
          {#if error}<div role="alert">{error}</div>{/if}
        </div>
        <div class="output">
          <h3>{ticket ? service?.write === "editor" ? "文档参数" : "运行结果" : "可用功能"}</h3>
          {#if ticket && service?.write === "editor"}
            {#if form !== undefined}
              {#key form}
                <GameArguments edit bind:this={editor} schema={form} label={service.label}
                  disabled={!!phase} changed={dirty => { clearResult(); pending = dirty; }} />
              {/key}
              <button class="btn primary" disabled={!!phase || !!unavailable} onclick={apply}>应用修改</button>
            {/if}
          {:else if response}
            {#key response}
              {@const origin = response}
              {@const edits = origin.reply.view?.edits?.filter(e => e.game === gameId) ?? []}
              {@const prepared = origin.reply.prepared}
              {#if ticket?.session === origin.session && (prepared || edits.length)}
                <div class="offers" role="group" aria-label="建议修改">
                  {#if prepared}
                    <button class="btn primary" disabled={!!phase || pending}
                      onclick={() => write({kind:"adopt", id:prepared.id}, origin)}>
                      {prepared.label}
                    </button>
                  {/if}
                  {#each edits as edit}
                    {@const source = edit.capability + "/" + edit.provider}
                    <button class="btn" class:primary={!prepared && edits.length === 1} title={source} disabled={!!phase || pending}
                      onclick={() => write({kind:"apply",capability:edit.capability,provider:edit.provider,input:edit.input}, origin)}>
                      {edit.label}{#if prepared || edits.length > 1}<small>{source}</small>{/if}
                    </button>
                  {/each}
                </div>
              {/if}
              <GameReport reply={origin.reply} filename={gameId + "-" + (operation || "solve") + ".json"} />
            {/key}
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
  {#if proposal}
    <dialog class="confirm" use:show aria-label="放弃修改" oncancel={e => { e.preventDefault(); e.stopPropagation(); proposal = null; }}>
      <h3>放弃修改？</h3>
      <p>{proposalText}</p>
      <div class="bar">
        <button class="btn primary" onclick={() => { proposal = null; }}>继续编辑</button>
        <button class="btn" onclick={acceptLeave}>放弃修改</button>
      </div>
    </dialog>
  {/if}
</section>

<style>
  dialog { width: min(980px, 94vw); padding: 0; color: var(--text); background: var(--panel);
    border: 1px solid var(--line-strong); border-radius: 12px; }
  dialog::backdrop { background: rgb(0 0 0 / 48%); }
  .document { height: 100%; min-height: 0; background: var(--panel); }
  .tools { display: flex; flex-direction: column; height: 100%; }
  header h2 { overflow: hidden; white-space: nowrap; text-overflow: ellipsis; }
  header span { flex-shrink: 0; }
  header, .bar { display: flex; align-items: center; gap: 10px; }
  header { border-bottom: 1px solid var(--line); padding: 12px 18px; }
  header .btn { margin-inline-start: auto; }
  h2, h3, h4, p { margin: 0; }
  h2 { font-size: 18px; }
  h3 { font-size: 16px; }
  h4 { margin-top: 14px; }
  p, summary, header span { color: var(--muted); font-size: 13px; line-height: 1.55; }
  summary { cursor: pointer; margin-top: 16px; }
  .columns { flex: 1; min-height: 0; display: grid; grid-template-columns: clamp(320px, 35vw, 540px) minmax(0, 1fr); }
  .setup, .output { display: flex; flex-direction: column; padding: 18px; gap: 10px;
    min-height: 0; overflow: auto; overflow-wrap: anywhere; }
  .setup { border-right: 1px solid var(--line); }
  .setup > *, .output > * { flex-shrink: 0; }
  .output { background: var(--panel-elev); }
  .bar { flex-wrap: wrap; justify-content: space-between; }
  .open button { flex: 1 0 auto; }
  fieldset { display: grid; gap: 7px; margin: 0; min-width: 0; padding: 10px;
    border: 1px solid var(--line); border-radius: 6px; }
  fieldset label { display: flex; align-items: center; gap: 6px; cursor: pointer; }
  legend { color: var(--muted); font-size: 13px; }
  .edits { justify-content: flex-start; gap: 6px; }
  .edits button:last-child { margin-left: auto; }
  .offers { display: flex; flex-wrap: wrap; gap: 6px; }
  .offers button { flex: 1 1 auto; white-space: normal; min-width: 0; }
  .offers small { display: block; color: var(--muted); }
  dialog.confirm { width: min(410px, 84vw); padding: 20px; }
  .confirm p { margin: 10px 0 16px; color: var(--text); }
  .confirm .bar { justify-content: end; }
  label { display: grid; gap: 5px; font-weight: 500; font-size: 13px; }
  textarea, select { width: 100%; min-width: 0; box-sizing: border-box; }
  textarea { font: 12px/1.55 var(--mono); resize: vertical; color: var(--text); background: var(--input-bg);
    padding: 10px; border: 1px solid var(--line); border-radius: 6px; }
  [role="alert"], .notice { white-space: pre-wrap; color: var(--warn); }
  .files { padding-block: 10px; border-block: 1px solid var(--line); }
  @media (max-width: 740px) {
    .columns { display: block; overflow-y: auto; }
    .setup { border-right: none; }
    .output { min-height: 280px; }
  }
</style>
