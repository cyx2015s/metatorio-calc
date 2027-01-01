<script lang="ts">
  import { onDestroy, setContext, untrack } from "svelte";
  import { IconCache } from "$lib/runtime/icon-cache";
  import { guardWindow } from "./exit.svelte";
  import { documentTabs, type DocumentTab } from "./tabs.svelte";
  import type { GameDocumentTicket_Serialize as Ticket, ChosenDocument, DocumentSource, GameDocumentEdit, GameQuery, SelectionChoice, Value } from "$lib/runtime/game-bindings";
  import { documents, discard, nativeGames, refreshTabs, saveTab, closeTab as closeDocument } from "./session.svelte";
  import { downloadFile } from "$lib/ui/download";
  import { decodeExtension } from "$lib/ui/input";
  import GameArguments from "./GameArguments.svelte";
  import GameSheet from "./GameSheet.svelte";
  import type { Worksheet, RowEdit, CapabilityDescriptor } from "$lib/runtime/game-bindings";
  import GameReport from "./GameReport.svelte";

  let { tab }: { tab: DocumentTab } = $props();
  const tabs = documentTabs();
  const initial = untrack(() => tab.initial);
  const { cancelAnalysis, openGameDocument, queryGameDocument, editGameDocument, saveGameDocument } = documents;
  const games = nativeGames();
  // Launch parameters only initialize this tab. Neither a retry nor a
  // picker cancellation may overwrite a user's subsequent file selection.
  let gameId = $state(untrack(() => initial?.game ?? tab.reading?.game ?? games[0]?.id ?? ""));
  const game = $derived(games.find(item => item.id === gameId));
  const operations = $derived(game?.capabilities.filter(item => item.input_schema !== null) ?? []);
  let operation = $state("");
  const service = $derived(operations.find(item => item.id === operation));
  let provider = $state("");
  function blocked(item: CapabilityDescriptor, id: string | null | undefined) {
    return ticket?.unavailable?.find(b => b.capability === item.id && b.provider === id)?.reason;
  }
  function enabled(item: CapabilityDescriptor) {
    return item.unavailable ? [] : item.providers.filter(p =>
      (item.contributors == null || item.contributors.includes(p.id)) && !blocked(item,p.id));
  }
  const providers = $derived(service ? enabled(service) : []);
  const preferred = $derived(providers.find(p => p.id === service?.default_provider));
  const implementation = $derived(provider ? providers.find(p => p.id === provider) : preferred);
  const unavailable = $derived(service?.unavailable || (service && blocked(service,provider || service.default_provider)) ||
    (service && !providers.length ? "没有启用的实现" : service && !implementation ? "请指定一个可用的实现" : ""));
  let picker = $state<HTMLInputElement>();
  let selection = $state<GameArguments>();
  let menu = $state.raw<{ input: DocumentSource<number>; choices: SelectionChoice[] }>();
  let range = $state.raw<SelectionChoice>();
  let argumentsForm = $state<GameArguments>();
  let chosen = $state.raw<ChosenDocument | null>(untrack(() => initial?.source ?? null));
  let source = $state("");
  let imported = $state("");
  const filename = $derived(chosen?.name ?? imported);
  let directory = $state(untrack(() => !!game?.document?.data_directory));
  // Opening a starter leaves the user's file or pasted input untouched.
  let openedExample = $state(false);
  // Keep the form's base only while there is unsent input. A save may change
  // the binding without changing the document revision.
  let draft = $state.raw<Ticket | null>(null);
  let loaded = $state<string>();
  const pending = $derived(!!draft);
  const stale = $derived(!!draft && (draft.session !== tab.ticket?.session ||
    draft.file?.binding !== tab.ticket?.file?.binding));
  const ticket = $derived(stale ? draft : tab.ticket);
  const images = $derived(ticket ? {cache: new IconCache(ticket.game, documents.documentAsset), scope: ticket.session} : null);
  setContext(IconCache, () => images);
  let job = $state("");
  let phase = $state<"reading" | "choosing" | "opening" | "running" | "writing" | "saving" | null>(null);
  let editor = $state<GameArguments>();
  let form = $state.raw<Value>();
  let sheet = $state.raw<Worksheet>();
  let controls = $state<GameSheet>();
  let presetId = $state("");
  let approvals = $state.raw<string[]>([]);
  const preset = $derived(sheet?.presets.find(p => p.id === presetId) ?? sheet?.presets[0]);
  const consentKey = $derived(JSON.stringify([operation, implementation?.id, preset?.id, preset?.input, preset?.consent]));
  const needsConsent = $derived(!!preset?.consent && !approvals.includes(consentKey));
  const live = $derived(service?.write === "worksheet" && !unavailable);
  const calculating = $derived(live && phase === "running" && !!sheet);
  const starter = $derived(operations.find(o => o.write === "worksheet" && !o.unavailable && o.default_provider));

  const title = $derived(ticket?.file?.name ?? (openedExample ? (starter ? "新建规划" : "示例文档") :
    filename || (source ? "粘贴的文档" : ticket?.title || "打开文档")));

  let pasted = $state(false);
  let proposal = $state.raw<(() => void) | null>(null);
  let proposalText = $state("");
  let feedback = $state("");
  let copy = $state.raw<Awaited<ReturnType<typeof saveGameDocument>> | null>(null);
  let cancelling = $state(false);
  const writable = $derived(!!game?.document?.writable);
  const editable = $derived(operations.some(item => item.write && enabled(item).length));
  let saving = $state(false);
  const paused = $derived(stale || tabs.current !== tab || saving || !!proposal || !!tabs.exit.question || tabs.exit.busy);
  const linked = $derived(!!ticket?.file && !ticket.file.protected);
  const writing = $derived(phase === "writing");
  let error = $state("");
  type Result = {session: string; reply: GameQuery};
  let response = $state.raw<Result | null>(null);

  function show(dialog: HTMLDialogElement) {
    dialog.showModal();
    return { destroy: () => dialog.close() };
  }

  function clearCopy() {
    error = feedback = "";
    copy = null;
  }

  function clearResult() {
    response = null;
    clearCopy();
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

  function closeTab() {
    const close = () => release(true);
    if (!pasted) return leave(close);
    proposalText = "这份粘贴的原文还没有打开。关闭文档会丢弃原文和本页的修改。";
    proposal = close;
  }

  function leave(action: () => void, dropDocument = true) {
    if (writing || saving || tabs.exit.busy || proposal) return;
    if (pending || (dropDocument && ticket?.modified)) {
      proposalText = dropDocument && ticket?.modified
        ? "修改只保留在这个窗口。离开会丢弃当前副本和历史，请先保存需要保留的内容。"
        : "这份表单有尚未应用的修改。";
      const seen = ticket;
      proposal = () => {
        if (seen?.session !== tab.ticket?.session || seen?.file?.binding !== tab.ticket?.file?.binding ||
            seen?.modified !== tab.ticket?.modified) {
          error = "文档或保存位置已更改，请重新确认。";
          return;
        }
        action();
      };
    } else action();
  }

  function forgetForm() {
    form = undefined;
    controls?.reset();
    draft = null;
  }

  function clearMenu() {
    menu = undefined;
    range = undefined;
  }

  // Hidden tabs stay mounted. A late single choice must not launch a
  // companion picker for a tab that the user has already left.
  $effect(() => {
    if (tabs.current !== tab) untrack(() => {
      if (phase === "choosing") stop();
      clearMenu();
    });
  });

  async function release(closeTab = false) {
    if (writing || saving) return;
    stop();
    clearMenu();
    if (ticket) {
      saving = true;
      try { await closeDocument(ticket); await refreshTabs(); }
      catch (e) { error = String(e); return; }
      finally { saving = false; }
      tab.attach();
      loaded = undefined;
    }
    approvals = [];
    sheet = undefined;
    presetId = operation = provider = "";
    openedExample = false;
    forgetForm();
    clearResult();
    if (closeTab) tabs.close(tab);
  }

  function history(kind: "undo" | "redo") {
    if (calculating) stop();
    leave(() => write({kind}), false);
  }

  untrack(() => {
    tab.pane = {
      get title() { return title; },
      get game() { return gameId; },
      get draft() { return pending || pasted; },
      get modified() { return pending || !!ticket?.modified || pasted; },
      get busy() { return !!phase || saving; },
      get blocked() { return paused; },
      get escape() { return writing ? undefined : closeTab; },
      get save() { return ticket && writable && (!phase || calculating) ? () => save(false) : undefined; },
      get saveAs() { return ticket && writable && (!phase || calculating) ? () => save(true) : undefined; },
      get undo() { return ticket?.can_undo && (!phase || calculating) ? () => history("undo") : undefined; },
      get redo() { return ticket?.can_redo && (!phase || calculating) ? () => history("redo") : undefined; },
    };
  });

  guardWindow(() => ({
    unsaved: tab.pane && (pending || pasted) ? [tab.pane.title + " · 未应用的草稿"] : [],
    writing: writing || saving || phase === "saving",
    confirming: !!proposal,
  }));

  function acceptLeave() {
    const action = proposal;
    proposal = null;
    action?.();
  }

  function clearInput(clear = true) {
    clearMenu();
    discard(chosen);
    chosen = null;
    imported = source = "";
    pasted = false;
    if (clear) clearResult();
  }

  onDestroy(() => { tab.pane = null; stop(); discard(chosen); });

  function chooseOperation(id: string) {
    clearResult();
    operation = id;
    chooseProvider("");
  }

  function chooseProvider(id: string) {
    clearResult();
    forgetForm();
    provider = id;
    sheet = undefined;
    presetId = "";
    if (ticket && (live || service?.write === "editor") && !unavailable) void run("running", loadForm);
  }

  function chooseGame(id: string) {
    if (ticket || saving) return;
    void release();
    chooseOperation("");
    gameId = id;
    directory = !!game?.document?.data_directory;
  }

  async function run(kind: NonNullable<typeof phase>, task: (id: string) => Promise<void>) {
    if (job || saving) return;
    // Saving reads the current ticket. The host keeps its exact proposal live.
    if (kind === "saving") clearCopy();
    else clearResult();
    const id = job = crypto.randomUUID();
    phase = kind;
    cancelling = false;
    try { await task(id); }
    catch (e) {
      if (job === id) {
        // The file may have changed since the loader produced its choices.
        if (kind === "opening") clearMenu();
        error = String(e);
      }
    }
    finally {
      if (job === id) {
        job = "";
        phase = null;
      }
    }
  }

  function pick() {
    void run("reading", async id => {
      const choice = await documents.pickGameDocument();
      if (!choice) return;
      if (job !== id) return discard(choice);
      clearInput();
      chosen = choice;
    });
  }

  function read(file: File | undefined) {
    if (picker) picker.value = "";
    if (!file) return;
    void run("reading", async id => {
      const text = decodeExtension(await file.arrayBuffer());
      if (job !== id) return;
      clearInput();
      source = text;
      imported = file.name;
    });
  }

  function open(input: DocumentSource<number>) {
    void run("opening", async id => {
      if (!game?.document?.has_selection_menu) {
        if (!selection) throw new Error("读取范围尚未就绪");
        return openSelected(id, input, selection.argumentText());
      }
      phase = "choosing";
      const { choices, version } = await documents.gameDocumentMenu(id, gameId, input);
      if (job !== id || tabs.current !== tab) return;
      const prepared = input && typeof input === "object" ? { file: input.file, version } : input;
      if (choices.length === 1) return openSelected(id, prepared, choices[0].selection);
      menu = { input: prepared, choices };
    });
  }

  function openChoice() {
    if (!menu || !range) return;
    const { input } = menu;
    const { selection } = range;
    void run("opening", id => openSelected(id, input, selection));
  }

  async function openSelected(id: string, input: DocumentSource<number>, selected: string) {
    phase = "opening";

    tab.opening = true;
    try {
      const current = await openGameDocument(id, gameId, input, selected, directory);
      if (!current) return;
      if (job !== id) {
        await closeDocument(current);
        await refreshTabs();
        return;
      }
      clearMenu();
      if (input !== null) pasted = false;
      openedExample = input === null;
      await refreshTabs();
      tab.attach(current);
    } finally {
      tab.opening = false;
    }
    if (job === id && ticket) await readPublished(id);
  }

  // A file-only change updates the title and save controls without rebuilding
  // the editor, dropping focus or invalidating a reviewed solver answer.
  $effect(() => {
    const current = tab.ticket;
    if (!tab.reading || writing || saving || tab.opening || pending || proposal ||
        (current && current.session === loaded)) return;
    untrack(() => {
      stop();
      if (!current) tabs.close(tab);
      else void run("running", readPublished);
    });
  });

  async function readPublished(id: string) {
    if (!ticket) return;
    const first = !loaded;
    loaded = ticket.session;
    forgetForm();
    clearResult();
    sheet = undefined;
    approvals = [];
    if (first) chooseDefault();
    await loadForm(id);
  }

  function chooseDefault() {
    const primary = operations.find(item => item.write === "worksheet" && item.default_provider &&
      enabled(item).some(p => p.id === item.default_provider));
    operation = primary?.id ?? "";
    provider = "";
  }

  async function loadForm(id: string) {
    if (!ticket || !service || (service.write !== "editor" && !live) || unavailable) {
      sheet = undefined;
      return;
    }
    const session = ticket.session;
    const reply = await queryGameDocument(id, session, service.id, provider || null, "{}")
      .catch(e => { if (job === id) sheet = undefined; throw e; });
    if (job !== id || ticket?.session !== session) return;
    if (live) {
      if (!reply.worksheet) { sheet = undefined; throw new Error("无法读取工作表"); }
      sheet = reply.worksheet;
      phase = "running";
      await solveSheet(id);
    } else {
      form = JSON.parse(reply.raw).result;
    }
  }

  async function solveSheet(id: string) {
    if (!ticket || !preset || pending || needsConsent || !service || !live) return;
    const session = ticket.session;
    const result = await queryGameDocument(id, session, service.id, provider || null,
      JSON.stringify({preset: preset.id}));
    if (job === id && ticket?.session === session && !pending) response = {session, reply: result};
  }

  function refresh() {
    if (calculating) stop();
    void run("running", solveSheet);
  }

  function draftChanged(dirty: boolean) {
    if (calculating) stop();
    clearResult();
    draft = dirty ? draft ?? ticket : null;
    if (!dirty && live) refresh();
  }

  function submitRows(edits: RowEdit[]) {
    if (!service || !live) return;
    if (calculating) stop();
    write({kind:"apply", capability:service.id, provider:provider || null, input:JSON.stringify(edits)});
  }

  function write(edit: GameDocumentEdit, origin?: Result, saveAs?: boolean) {
    if (!ticket || stale || ticket.session !== loaded) return;
    if (origin && (origin !== response || origin.session !== ticket.session || pending)) return;
    const session = ticket.session;
    void run("writing", async id => {
      const next = await editGameDocument(id, session, edit);
      await refreshTabs();
      forgetForm();
      if (tab.ticket?.session !== next.session) return;
      loaded = next.session;
      feedback = next.session === session ? "参数没有变化" :
        edit.kind === "undo" ? "已撤销" : edit.kind === "redo" ? "已重做" : "已应用修改";
      // A linked edit has already tried to write its own revision.
      if (saveAs === true || (saveAs === false && !linked)) await persist(true);
      await loadForm(id);
    });
  }

  function apply() {
    if (!editor || unavailable || service?.write !== "editor") return;
    try { write({ kind: "apply", capability: service.id, provider: provider || null, input: editor.argumentText() }); }
    catch (e) { error = String(e); }
  }

  function save(saveAs: boolean) {
    if (pending) {
      const row = controls?.takeAutoEdit();
      if (row && live && service) {
        write({ kind: "apply", capability: service.id, provider: provider || null, input: JSON.stringify([row]) },
          undefined, saveAs);
      } else error = "请先确认或放弃当前表单的修改。";
      return;
    }
    void persist(saveAs || !linked);
  }

  // Persist the current publication even when a read-only solve is in flight.
  // A cancelled picker leaves its original binding and dirty state untouched.
  async function persist(saveAs: boolean) {
    if (!ticket || saving) return;
    const session = ticket.session;
    saving = true;
    try {
      const saved = await saveTab(ticket, saveAs);
      if (!saved) return;
      await refreshTabs();
      if (ticket?.session !== session || ticket.file?.binding !== saved.file?.binding) return;
      if (saveAs && !openedExample) clearInput(false);
      feedback = "已保存 " + saved.file?.name;
    } catch (e) {
      error = String(e);
    } finally {
      saving = false;
    }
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
    const original = ticket?.file?.name ?? (openedExample ? "" : filename);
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

<section class="document" aria-label="游戏文档" inert={saving}>
  {#if saving}<span role="status">正在保存文档…</span>{/if}
  {#if stale && !writing}
    <div role="alert" class="notice">
      {tab.ticket ? "其他视图已修改文档或保存位置，草稿已暂停提交。" : "其他视图已关闭文档，保留本页草稿供核对。"}
      {#if tab.ticket?.session === draft?.session}
        <button class="btn" onclick={() => { draft = tab.ticket; }}>改用{tab.ticket?.file?.name ?? "当前位置"}</button>
      {/if}
      <button class="btn" onclick={forgetForm}>放弃草稿并{tab.ticket ? "重读" : "关闭"}</button>
    </div>
  {/if}
  <div class="tools" inert={stale && !writing}>
    <header>
      <h2>{game?.label ?? "游戏文档"}</h2>
      <span>{pending ? "待应用" : ticket?.modified ? "未保存" : linked ? "自动保存" : editable ? "可编辑" : writable ? "可另存为" : "只读"}</span>
      <button class="btn ghost" aria-label="关闭文档" title="关闭此文档（Esc）" disabled={writing} onclick={closeTab}>×</button>
    </header>
    {#if game?.document}
      <div class="columns">
        <div class="setup">
          {#if !ticket}
          <label>游戏加载器
            <select value={gameId} disabled={!!phase || !!ticket} onchange={e => chooseGame(e.currentTarget.value)}>
              {#each games as item (item.id)}
                <option value={item.id}>{item.label} · {item.id}</option>
              {/each}
            </select>
          </label>
          <p>{game.description}</p>
            <div class="bar">
              <input hidden type="file" aria-label="选择原生文档" bind:this={picker} onchange={e => read(e.currentTarget.files?.[0])} />
              <button class="btn" disabled={!!phase} onclick={pick}>{filename ? "更换文件…" : "选择文件…"}</button>
              <button class="btn ghost" disabled={!!phase} onclick={() => picker?.click()}>导入副本…</button>
              {#if filename}
                <button class="btn ghost" disabled={!!phase} onclick={() => clearInput()}>移除文件</button>
              {/if}
            </div>
            {#if filename}
              <strong>{filename}</strong>
              {#if imported}<p>已导入副本，不会改动原文件。</p>
              {:else if writable}<p>打开后将自动保存修改。需要保留原件时，请改用「导入副本」。</p>{/if}
            {:else}
              <details class="paste" open={!starter || pasted}>
                <summary>粘贴游戏文档</summary>
              <label>或粘贴游戏文档
                <textarea disabled={!!phase} rows="8" spellcheck="false" value={source}
                  oninput={e => { source = e.currentTarget.value; pasted = !!source; clearMenu(); clearResult(); }}></textarea>
              </label>
              </details>
            {/if}
          {/if}
          {#if menu}
            <label>读取范围
              <select bind:value={range} disabled={!!phase}>
                <option value={undefined} disabled>请选择读取范围…</option>
                {#each menu.choices as choice}
                  <option value={choice}>{choice.label}</option>
                {/each}
              </select>
            </label>
          {:else if !game.document.has_selection_menu}
            {#key gameId}
              <GameArguments bind:this={selection} schema={game.document.selection_schema}
                label="读取范围" changed={clearResult} disabled={!!phase} hidden={!!ticket} />
            {/key}
          {/if}
          {#if !ticket}
            {@const openLabel = directory ? "选择目录并打开…" : game.document.data ? "选择配套数据并打开…" : "打开文档"}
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
              {#if menu}
                <button class="btn primary" disabled={!!phase || !range} onclick={openChoice}>{openLabel}</button>
                <button class="btn ghost" disabled={!!phase} onclick={clearMenu}>取消选择</button>
              {:else}
                {#if starter && game.document.has_example}
                  <button class="btn primary" disabled={!!phase} onclick={() => open(null)}>{directory ? "选择目录并新建规划…" : "新建规划"}</button>
                {/if}
                <button class="btn" class:primary={!starter || !!source || !!chosen}
                  disabled={!!phase || (!!starter && !source && !chosen)}
                  onclick={() => open(chosen ? {file: chosen.file, version: null} : source)}>
                  {game.document.has_selection_menu ? "打开文档" : openLabel}
                </button>
                {#if game.document.has_example && !starter}
                  <button class="btn" disabled={!!phase} onclick={() => open(null)}>打开示例</button>
                {/if}
              {/if}
            </div>
          {:else}
            <div class="bar files">
              <strong>{title}{ticket.data_name ? " + " + ticket.data_name : ""}</strong>
              <button class="btn" disabled={writing} onclick={() => leave(release)}>更换文档或范围</button>
            </div>
            {#if ticket.warnings.length}
              {#if live}
                <details class="limits"><summary>计算范围与假设 · {ticket.warnings.length}</summary>
                  <div class="notice">{ticket.warnings.join("\n")}</div>
                </details>
              {:else}
                <div class="notice" role="alert">{ticket.warnings.join("\n")}</div>
              {/if}
            {/if}
            {#if ticket.file?.protected && writable}
              <p class="notice">原文件受保护。保存时需另选文件，后续修改会自动保存到新文件。</p>
            {/if}
            {#if ticket.file?.error}<div role="alert">{ticket.file.error} 可重试保存或另存为。</div>{/if}
            {#if ticket.file?.selection && ticket.file.selection !== "{}"}
              <details><summary>重新打开文件时的读取范围</summary><code>{ticket.file.selection}</code></details>
            {/if}
            {#if writable}
              <div class="bar edits">
                <button class="btn" disabled={!!phase || pending} onclick={prepareCopy}>下载文档副本</button>
              </div>
            {/if}
            {#if writable && pending && !live}<p>请先应用修改，再保存文档。</p>{/if}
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
                  <option value={item.id}>{item.label + (!enabled(item).length ? "（未启用）" : "")}</option>
                {/each}
              </select>
            </label>
            {#if service}
              {#if !live}<p>{service.description}</p>{/if}
              {#if providers.length && (!live || providers.length > 1 || !preferred)}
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
            {:else if live}
              {#if sheet}
                {#if preset}
                  <div class="modes" role="group" aria-label="计算方式">
                    {#each sheet.presets as mode (mode.id)}
                      <button class="btn" class:primary={preset.id === mode.id} aria-pressed={preset.id === mode.id}
                        disabled={pending || (!!phase && !calculating)}
                        onclick={() => { presetId = mode.id; refresh(); }}>{mode.title}</button>
                    {/each}
                  </div>
                  <p>{preset.description}</p>
                {/if}
                <GameSheet bind:this={controls} {sheet} changed={draftChanged} submit={submitRows}
                  disabled={paused || (!!phase && !calculating)} />
              {:else if !phase}
                <button class="btn" onclick={() => run("running", loadForm)}>重新读取工作表</button>
              {/if}
            {:else if service?.write === "editor"}
              <p>应用后可切换到基础求解或其他功能检查结果。</p>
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
              <span role="status">{phase === "reading" ? "正在读取文件…" : phase === "choosing" ? "正在读取可用范围…" : phase === "opening" ? "正在打开文档…" :
                phase === "writing" ? "正在应用修改…" : phase === "saving" ? "正在生成文档…" : "正在计算…"}</span>
              <button class="btn" disabled={cancelling} onclick={stop}>{cancelling ? "正在取消…" : "取消任务"}</button>
            </div>
          {/if}
          {#if error && !live}<div role="alert">{error}</div>{/if}
        </div>
        <div class="output">
          <h3>{ticket ? live ? "规划结果" : service?.write === "editor" ? "文档参数" : "运行结果" : "可用功能"}</h3>
          {#if live && error}<div role="alert">{error}</div>{/if}
          {#if ticket && service?.write === "editor"}
            {#if form !== undefined}
              {#key form}
                <GameArguments edit bind:this={editor} schema={form} label={service.label}
                  disabled={!!phase} changed={draftChanged} />
              {/key}
              <button class="btn primary" disabled={!!phase || !!unavailable} onclick={apply}>应用修改</button>
            {/if}
          {:else if response}
            {#key response}
              {@const origin = response}
              {@const edits = origin.reply.actions ?? []}
              {#if ticket?.session === origin.session && edits.length}
                <div class="offers" role="group" aria-label="建议修改">
                  {#each edits as edit (edit.id)}
                    {@const source = edit.capability + "/" + edit.provider}
                    <button class="btn" class:primary={edits.length === 1} title={source} disabled={!!phase || pending}
                      onclick={() => write({kind:"adopt", id:edit.id}, origin)}>
                      {edit.label}{#if edits.length > 1}<small>{source}</small>{/if}
                    </button>
                  {/each}
                </div>
              {/if}
              {#if origin.reply.problem}
                <div role="alert">{origin.reply.problem.message}</div>
                <div class="offers" role="group" aria-label="查看相关设置">
                  {#each origin.reply.problem.hints as hint}
                    <button class="btn" disabled={!!phase || pending || origin.session !== ticket?.session}
                      onclick={() => controls?.reveal(hint)}>{hint.label}</button>
                  {/each}
                </div>
              {:else}
                <GameReport reply={origin.reply} filename={gameId + "-" + (operation || "solve") + ".json"} />
              {/if}
            {/key}
          {:else if ticket && live}
            {#if pending}
              <p>正在编辑。提交完整记录后自动更新结果。</p>
            {:else if needsConsent}
              <p class="notice">{preset?.consent}</p>
              <button class="btn primary" disabled={!!phase} onclick={() => { approvals = [...approvals,consentKey]; refresh(); }}>接受估算并启用实时计算</button>
            {:else if phase}
              <p role="status">{writing ? "正在应用修改…" : "正在计算…"}</p>
            {:else if sheet && preset}
              <button class="btn" onclick={refresh}>重新计算</button>
            {/if}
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
  .modes { display: flex; gap: 5px; flex-wrap: wrap; }
  .modes button { flex: 1 1 auto; }
  .limits summary, .paste summary { margin-top: 0; }
  .limits .notice { font-size: 13px; margin-top: 6px; line-height: 1.55; }
  .paste label { margin-top: 8px; }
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
