<script lang="ts">
  import { guardWindow } from "$lib/documents/exit.svelte";
  import { onDestroy, onMount } from "svelte";
  import {
    activityLoaders, cancelAnalysis, configureActivity, evaluateActivityCatalog,
    inspectActivityProject, prepareActivityFile,
  } from "../../runtime/client";
  import type {
    ActivityBound_Serialize as Bound, ActivityReport_Serialize as Report,
    ActivityRequest_Deserialize as Request, LpSolver,
  } from "../../runtime/activity-bindings";
  import { createBackdropClose } from "../modal-backdrop";
  import { decodeExtension } from "../input";
  import { downloadFile } from "../download";
  import ActivityParameters, { ParameterDraft } from "./ActivityParameters.svelte";
  import ActivityExchange from "./ActivityExchange.svelte";
  import ActivityProjectReview from "./ActivityProjectReview.svelte";

  type Preview = Extract<Report, { status: "preview" }>;
  type Solution = Extract<Report, { status: "solved" }>;
  type Entry = (Preview | Solution)["activities" | "rows"][number];
  type View = "activities" | "rows" | "usage";
  type Phase = "reading" | "preview" | "editing" | "solving" | "packing" | "inspecting";
  type Source = { loader: string; name: string; json: string };
  type Candidate = Source & { reason: string };
  type Project = { name: string; bytes: ArrayBuffer; recovery: Awaited<ReturnType<typeof inspectActivityProject>> };
  const status = {
    reading: "正在读取文件", preview: "正在编译模型", editing: "正在校验参数", solving: "正在求解",
    packing: "正在生成模型文件", inspecting: "正在检查工程包",
  };
  const fidelity = { exact: "在所列假设下精确", approximate: "近似模型", unsupported: "不支持求解" };
  const solverNames: Partial<Record<LpSolver, string>> = { highs: "HiGHS", soplex: "SoPlex", clarabel: "Clarabel" };
  const pageSize = 20;

  let { close }: { close: () => void } = $props();
  let picker: HTMLInputElement;
  let projectPicker: HTMLInputElement;
  let active = true;
  let discovering = $state(true);
  let loaders = $state.raw<Awaited<ReturnType<typeof activityLoaders>>>([]);
  let loader = $state("");
  const selectedLoader = $derived(loaders.find(item => item.id === loader));
  // Even a broken plugin group cannot replace the built-in catalog parser.
  // Ask explicitly for this format instead of guessing a missing game.
  const portableOnly = $derived(!discovering && !loaders.length);
  let sourceName = $state("");
  let loaded = $state.raw<{ loader: string; json: string; preview: Preview }>();
  let editor = $state.raw<ParameterDraft>();
  // An unsuccessful import never becomes a solve source or an undo step.
  // Its form and the active document's draft have independent lifetimes.
  let candidate = $state.raw<Candidate>();
  let repair = $state.raw<ParameterDraft>();
  let original = $state.raw<Candidate>();
  let review = $state.raw<Project>();
  let frozen = $state.raw<Project>();
  let history = $state.raw<string[]>([]);
  let cursor = $state(0);
  let confirmation = $state.raw<{ label: string; message: string; proceed: () => void }>();
  let showSource = $state(false);
  let solution = $state.raw<Solution>();
  let method = $state<LpSolver | "column-generation" | "">("");
  let accepted = $state(false);
  let error = $state("");
  let notice = $state("");
  let phase = $state<Phase>();
  let runId = "";
  let view = $state<View>("activities");
  let search = $state("");
  let page = $state(1);

  const preview = $derived(loaded?.preview);
  const loading = $derived(phase === "reading" || phase === "preview" || phase === "inspecting");
  const approximate = $derived(preview?.model.fidelity === "approximate");
  // A browser download starts a transfer, it cannot attest that a backup
  // reached disk. Redo entries are also lost when the session closes.
  const hasEdits = $derived(!!original || history.length > 1 || !!editor?.changes.length);
  const dirty = $derived(hasEdits || !!repair?.changes.length);
  guardWindow(() => ({
    unsaved: dirty ? ["外部生产模型"] : [],
    writing: phase === "editing" || phase === "packing",
    confirming: !!confirmation,
  }));
  const canSolve = $derived(!phase && !review && !editor && !candidate && method !== "" && loaded?.loader === loader &&
    (preview?.model.fidelity === "exact" || (approximate && accepted)));
  const rowUnits = $derived(new Map(preview?.rows.map(row => [row.id, row.unit])));
  const netTerms = $derived(preview?.activities.reduce((count, a) => count + a.terms.length, 0));
  const entries = $derived<Entry[]>(view === "rows" ? solution?.rows ?? preview?.rows ?? []
    : view === "usage" ? solution?.activities ?? [] : preview?.activities ?? []);
  const query = $derived(search.trim().toLowerCase());
  const filtered = $derived(query
    ? entries.filter(r => r.id.toLowerCase().includes(query) || r.unit.toLowerCase().includes(query))
    : entries);
  const pages = $derived(Math.max(1, Math.ceil(filtered.length / pageSize)));
  const visible = $derived(filtered.slice((page - 1) * pageSize, page * pageSize));

  function show(dialog: HTMLDialogElement) {
    dialog.showModal();
    return { destroy: () => dialog.close() };
  }

  function select(next: View) {
    view = next;
    search = "";
    page = 1;
  }

  function goToPage(field: HTMLInputElement) {
    const n = field.valueAsNumber;
    if (Number.isInteger(n) && n >= 1 && n <= pages) page = n;
    field.value = String(page);
  }

  function discardResult() {
    solution = undefined;
    if (view === "usage") select("activities");
    error = notice = "";
  }

  // Invalidate locally before requesting cancellation. A file read may
  // still be pending, or an IPC reply may already be on its way back.
  function stop() {
    const old = runId;
    runId = "";
    if (old && phase !== "reading") void cancelAnalysis(old).catch(() => {});
    phase = undefined;
  }

  function cancel() {
    if (phase === "solving") accepted = false;
    stop();
    notice = "本次操作已取消";
  }

  function confirmDiscard(label: string, message: string, proceed: () => void, needed = dirty) {
    if (needed) confirmation = { label, message, proceed };
    else proceed();
  }

  function keep() {
    confirmation = undefined;
  }

  function discard() {
    const next = confirmation;
    keep();
    next?.proceed();
  }

  function dismiss() {
    stop();
    confirmDiscard("舍弃并关闭", "关闭窗口将清除当前副本、参数草稿和撤销记录。请先下载需要保留的副本。", () => {
      active = false;
      close();
    });
  }
  const backdrop = createBackdropClose(dismiss);
  const keepBackdrop = createBackdropClose(keep);
  onMount(() => { void discover(); });
  onDestroy(() => { active = false; stop(); });

  async function discover() {
    discovering = true;
    error = "";
    try {
      const available = await activityLoaders();
      if (!active) return;
      if (!available.length) throw new Error("当前构建没有可用的模型加载器");
      loaders = available;
      loader = (available.find(item => item.is_default) ?? available[0]).id;
    } catch (e) {
      if (active) error = e instanceof Error ? e.message : String(e);
    } finally {
      if (active) discovering = false;
    }
  }

  function clearModel() {
    editor = repair = undefined;
    candidate = original = undefined;
    review = frozen = undefined;
    showSource = false;
    history = [];
    cursor = 0;
    sourceName = "";
    loaded = undefined;
    accepted = false;
    method = "";
    discardResult();
    select("activities");
  }

  function switchLoader(field: HTMLSelectElement) {
    const next = field.value;
    if (next === loader) return;
    // Keep the original decoder selected until replacement is confirmed.
    field.value = loader;
    stop();
    confirmDiscard("舍弃并切换", "切换加载器将清除当前副本、参数草稿和撤销记录。", () => {
      clearModel();
      loader = next;
    });
  }

  // Only the suggested download name depends on JSON syntax. Never pass
  // parsed values to the loader or re-encode a document for download.
  function jsonText(source: string) {
    try {
      JSON.parse(source.replace(/^\uFEFF/, ""));
      return true;
    } catch {
      return false;
    }
  }

  function download(data: string | ArrayBuffer, kind: "model" | "plan" | "catalog" | "original" | "project") {
    const plain = (kind === "model" || kind === "original") && typeof data === "string" && !jsonText(data);
    const type = kind === "project" ? "application/octet-stream" : plain ? "text/plain;charset=utf-8" : "application/json";
    const filename = kind === "project" ? "metatorio-project.mactivity" : `metatorio-${kind}.${plain ? "txt" : "json"}`;
    downloadFile(data, filename, type);
  }

  async function perform(stage: Phase, task: (id: string) => Promise<void>) {
    if (phase) return;
    error = notice = "";
    const id = runId = crypto.randomUUID();
    phase = stage;
    try {
      await task(id);
    } catch (e) {
      if (id === runId) {
        error = e instanceof Error ? e.message : String(e);
        if (stage === "solving") accepted = false;
      }
    } finally {
      if (id === runId) {
        runId = "";
        phase = undefined;
      }
    }
  }

  function checked(report: Report): Preview {
    if (report.status !== "preview") throw new Error("未收到模型预览");
    if (report.model.fidelity === "unsupported") {
      throw new Error(["不支持该模型", ...report.model.assumptions].join("\n"));
    }
    return report;
  }

  function publish(json: string, report: Preview, restore?: number) {
    // Keep only native text. Recompile on undo and redo, never resurrect
    // an old solve, pending edit, or permission to use approximations.
    if (restore == null) {
      history = [...history.slice(0, cursor + 1), json].slice(-21);
      cursor = history.length - 1;
    } else cursor = restore;
    loaded = { loader, json, preview: report };
    editor = undefined;
    showSource = false;
    accepted = false;
    discardResult();
    select("activities");
    if (!method || !report.available_solvers.includes(method === "column-generation" ? "highs" : method)) {
      method = report.available_solvers[0] ?? "";
    }
  }

  function replace({ name, loader: decoder, json }: Source, report: Preview,
    { repairedFrom, replay }: { repairedFrom?: Candidate; replay?: Project } = {}) {
    confirmDiscard("舍弃并替换", `打开「${name}」将替换当前副本，清除原有参数草稿和撤销记录。`, () => {
      clearModel();
      loader = decoder;
      sourceName = name;
      original = repairedFrom;
      frozen = replay;
      publish(json, report);
      if (original) notice = "已打开修复后的副本。请核对新的模型预览并下载保存。";
    }, repairedFrom ? hasEdits : dirty);
  }

  function readFile(input: HTMLInputElement, project = false) {
    const file = input.files?.[0];
    input.value = "";
    if (!file) return;
    // A file filter is only a hint. Never dispatch a package selected in
    // the model picker as a request to run the currently selected adapter.
    if (project || file.name.toLowerCase().endsWith(".mactivity")) inspect(file);
    else loadModel(file, file.name);
  }

  function saveCopy(output: "catalog" | "project") {
    const source = loaded;
    if (!source || phase || review || candidate || editor) return;
    // A replay has no native editor. Repacking the catalog would erase
    // the original source and its pinned adapter revision.
    if (frozen) {
      return download(output === "project" ? frozen.bytes : frozen.recovery.catalog, output);
    }
    void perform("packing", async id => {
      const data = await prepareActivityFile(
        id, source.loader, source.json, source.preview.revision, output,
      );
      if (id === runId && loaded === source) download(data, output);
    });
  }

  function inspect(file: File) {
    stop();
    review = undefined;
    void perform("reading", async id => {
      const bytes = await file.arrayBuffer();
      if (id !== runId) return;
      phase = "inspecting";
      const recovery = await inspectActivityProject(id, decodeExtension(bytes));
      if (id === runId) review = { name: file.name, bytes, recovery };
    });
  }

  function openProject(mode: "native" | "catalog") {
    const project = review;
    if (!project || phase) return;
    const { recovery, name } = project;
    const native = mode === "native";
    if (native && recovery.state !== "matching") return;
    const decoder = native ? recovery.loader : "catalog";
    // The reserved catalog parser is independent of optional loader discovery.
    if (native && !loaders.some(l => l.id === decoder)) return;
    const json = native ? recovery.source : recovery.catalog;
    // Both routes must match the inspected model. Never send a failed
    // package to the unpinned repair path.
    void perform("preview", async id => {
      const result = await evaluateActivityCatalog(id, json, "preview", decoder, recovery.revision);
      if (id !== runId || review !== project) return;
      const report = checked(result);
      if (report.revision !== recovery.revision) throw new Error("预览与工程包中的模型版本不一致。");
      replace({ name, loader: decoder, json }, report, native ? {} : { replay: project });
    });
  }

  function returnFromReview() {
    stop();
    review = undefined;
    error = notice = "";
  }

  function loadExample() {
    const example = selectedLoader?.example;
    if (example) loadModel(example.document, example.label);
  }

  // Stage the read and the complete preview. A decoding failure, cancellation
  // or a declined replacement leaves the entire active document in place.
  function loadModel(source: File | string, name: string) {
    const decoder = portableOnly ? "catalog" : selectedLoader?.id;
    if (!decoder) return;
    stop();
    void perform(typeof source === "string" ? "preview" : "reading", async id => {
      const data = typeof source === "string" ? source : await source.arrayBuffer();
      if (id !== runId) return;
      const json = typeof data === "string" ? data : decodeExtension(data);
      phase = "preview";
      try {
        const preview = checked(await evaluateActivityCatalog(id, json, "preview", decoder, null));
        if (id === runId) replace({ name, loader: decoder, json }, preview);
      } catch (e) {
        if (id !== runId) return;
        const reason = e instanceof Error ? e.message : String(e);
        if (repair) throw new Error(`未打开「${name}」，已保留修复草稿。\n${reason}`);
        candidate = { name, loader: decoder, json, reason };
      }
    });
  }

  function configure(changes: Parameters<typeof configureActivity>[3] = []) {
    const failed = candidate;
    const source = failed ?? loaded;
    if (!source || review || frozen || !selectedLoader?.editable) return;
    void perform("editing", async id => {
      const result = await configureActivity(id, source.loader, source.json, changes);
      if (id !== runId) return;
      if (!changes.length) {
        if (failed && !result.fields.length) throw new Error("加载器没有提供可修复的参数。");
        if (failed) repair = new ParameterDraft(result.fields);
        else editor = new ParameterDraft(result.fields);
      } else {
        // A native text codec may encode its defaults as zero bytes.
        if (result.document == null || !result.preview) throw new Error("缺少修改后的模型或预览");
        const preview = checked(result.preview);
        if (failed) return replace({ ...failed, json: result.document }, preview, { repairedFrom: failed });
        publish(result.document, preview);
        notice = "参数已应用到副本，请核对新的模型预览";
      }
    });
  }

  function closeEditor() {
    const draft = candidate ? repair : editor;
    confirmDiscard("舍弃草稿", "未应用的参数修改将丢失。当前模型及其撤销记录会保留。", () => {
      if (candidate) {
        repair = undefined;
        candidate = undefined;
      } else editor = undefined;
      error = notice = "";
    }, !!draft?.changes.length);
  }

  function restore(index: number) {
    const json = history[index];
    if (json === undefined || editor || candidate) return;
    void perform("preview", async id => {
      const report = await evaluateActivityCatalog(id, json, "preview", loader, null);
      if (id === runId) publish(json, checked(report), index);
    });
  }

  function solve() {
    if (!loaded || !method || !canSolve) return;
    const allow_approximate = approximate && accepted;
    const request: Request = method === "column-generation"
      ? { "column-generation": { allow_approximate } }
      : { full: { solver: method, allow_approximate } };
    discardResult();
    const source = loaded;
    void perform("solving", async id => {
      const report = await evaluateActivityCatalog(
        id, source.json, request, source.loader, source.preview.revision,
      );
      if (id !== runId) return;
      if (report.status !== "solved") throw new Error("未收到求解结果");
      if (report.revision !== source.preview.revision) throw new Error("求解结果来自其他预览，请重新载入");
      solution = report;
      select("usage");
    });
  }

  function signed(value: number | null) {
    if (value == null) return "—";
    return value > 0 ? "+" + value : String(value);
  }

  function bound(b: Bound) {
    if (b.equal != null) return "= " + b.equal;
    if (b["at-most"] != null) return "≤ " + b["at-most"];
    return "≥ " + b["at-least"];
  }
</script>

<dialog aria-label="外部生产模型" use:show {...backdrop} oncancel={e => { e.preventDefault(); dismiss(); }}>
  <div class="catalog">
    <header>
      <h2>外部生产模型</h2>
      <input hidden type="file" aria-label="生产模型文件" bind:this={picker}
        disabled={(!selectedLoader && !portableOnly) || !!review} onchange={e => readFile(e.currentTarget)} />
      <input hidden type="file" accept=".mactivity" aria-label="产线工程包文件" bind:this={projectPicker}
        disabled={discovering} onchange={e => readFile(e.currentTarget, true)} />
      <button class="btn" class:primary={!preview} disabled={!selectedLoader || !!review} onclick={() => picker.click()}>{sourceName ? "更换文件…" : "选择模型…"}</button>
      <button class="btn" disabled={discovering} title="先检查 .mactivity 工程包，再选择载入方式。"
        onclick={() => projectPicker.click()}>打开工程包…</button>
      <button class="btn ghost" aria-label="关闭外部生产模型" onclick={dismiss}>×</button>
    </header>
    <div class="content">
      {#if discovering}
        <p role="status">正在获取模型加载器…</p>
      {:else if selectedLoader && !review}
        <div class="loader">
          <label>模型加载器
            <select value={loader} onchange={e => switchLoader(e.currentTarget)} aria-describedby="loader-description">
              {#each loaders as item (item.id)}
                <option value={item.id}>{item.label}{item.is_default ? "（默认）" : ""}</option>
              {/each}
            </select>
          </label>
          <p id="loader-description"><code>{selectedLoader.id}</code> · {selectedLoader.description}</p>
        </div>
      {:else if !review}
        {#if portableOnly}
          <p class="warn">扩展列表不可用。仍可用内置解析器打开通用活动目录或复算工程包中的冻结目录。</p>
          <button class="btn" disabled={!!phase} onclick={() => picker.click()}>打开活动目录…</button>
        {/if}
        <button class="btn" disabled={!!phase} onclick={discover}>重试获取加载器</button>
      {/if}
      <div class="source">
        {#if sourceName}<strong title={sourceName}>{sourceName}</strong>{/if}
        {#if dirty}<span class="warn">有未保存的修改或撤销记录</span>{/if}
        <span>只读试算 · 原文件和当前项目保持不变</span>
      </div>
      {#if loaded && selectedLoader?.editable && !editor && !candidate && !loading && !review && !frozen}
        <div class="controls">
          <button class="btn" disabled={!!phase} onclick={() => configure()}>调整参数…</button>
          <button class="btn" disabled={!!phase || cursor === 0} onclick={() => restore(cursor-1)}>撤销参数</button>
          <button class="btn" disabled={!!phase || cursor+1 >= history.length} onclick={() => restore(cursor+1)}>重做参数</button>
          <button class="btn" aria-expanded={showSource} onclick={() => showSource = !showSource}>{showSource ? "收起副本" : "查看原生副本"}</button>
          <button class="btn" onclick={() => loaded && download(loaded.json, "model")}>下载副本</button>
          {#if original}
            <button class="btn" onclick={() => original && download(original.json, "original")}>下载修复前原文</button>
            <button class="btn" disabled={!!phase} onclick={() => { candidate = original; configure(); }}>从原文重新修复…</button>
          {/if}
        </div>
        {#if showSource}
          <p>可复制下方内容另存为 UTF-8 文本。关闭窗口或更换文件后，此副本将被清除。</p>
          <textarea class="source-text" rows="7" readonly aria-label="原生模型副本" value={loaded.json}
            onfocus={e => e.currentTarget.select()}></textarea>
        {/if}
      {/if}
      {#if phase}
        <div class="progress">
          <span role="status">{status[phase]}…</span>
          <button class="btn" onclick={cancel}>取消</button>
        </div>
      {:else if error}
        <p class="error" role="alert">{error}</p>
      {:else if notice}
        <p role="status">{notice}</p>
      {/if}
      {#if review}
        <ActivityProjectReview name={review.name} recovery={review.recovery} disabled={!!phase}
          nativeAvailable={loaders.some(l => l.id === review?.recovery.loader)}
          open={openProject} {download} close={returnFromReview} />
      {:else if loading}
        {#if loaded}<p>校验完成前保留原副本和撤销记录。</p>{/if}
      {:else if candidate}
        <section class="notes" aria-label="未通过预览的文件">
          <strong>未打开「{candidate.name}」</strong>
          <p class="error" role="alert">{candidate.reason}</p>
          {#if loaded}<p>原副本「{sourceName}」、参数和撤销记录已保留。</p>{/if}
          {#if !repair}
            <div class="controls">
              {#if selectedLoader?.editable}
                <button class="btn" disabled={!!phase} onclick={() => configure()}>尝试修复参数…</button>
              {/if}
              <button class="btn" disabled={!!phase} onclick={closeEditor}>{loaded ? "返回原副本" : "返回选择文件"}</button>
            </div>
          {/if}
        </section>
        {#if repair}
          <ActivityParameters draft={repair} repair disabled={!!phase} apply={configure} close={closeEditor} />
        {/if}
      {:else if editor}
        <ActivityParameters draft={editor} disabled={!!phase} apply={configure} close={closeEditor} />
      {:else if !preview}
        {#if !phase && selectedLoader}
          <section class="empty">
            <h3>{selectedLoader.example ? "选择模型文件或试用示例" : "选择模型文件"}</h3>
            <p>选择已安装的加载器，预览约束、活动和成本。文件须为该加载器支持的 UTF-8 文本。</p>
            <p>模型以非负连续活动量为变量，在满足全部约束的前提下最小化总成本。</p>
            {#if selectedLoader.example}
              <button class="btn" onclick={loadExample}>载入{selectedLoader.example.label}</button>
            {/if}
          </section>
        {/if}
      {:else}
        <section aria-label="模型说明">
          <h3>{preview.model.id}</h3>
          <div class="summary">
            <span class:warn={preview.model.fidelity !== "exact"}>{fidelity[preview.model.fidelity]}</span>
            <span>格式 v{preview.version}</span>
            <span>{preview.rows.length} 条约束</span>
            <span>{preview.activities.length} 项活动</span>
            <span>{netTerms} 个净系数</span>
            <span>成本单位 {preview.model.cost_unit}</span>
            <button class="btn" disabled={!!phase} onclick={() => saveCopy("project")}
              title={frozen ? "保留检查过的原工程包与原生参数。" : "将当前模型原文和完整活动目录存入 .mactivity，不含解、授权和编辑历史。"}>下载工程包</button>
            <button class="btn" disabled={!!phase}
              title="保存全部候选和假设。可用通用加载器独立复算，无法继续编辑原生参数。"
              onclick={() => saveCopy("catalog")}>下载活动目录</button>
          </div>
          {#if frozen}
            <div class="notes">
              <p>正在复算冻结目录。原加载器为 <code>{frozen.recovery.loader}</code>。下载工程包会保留原包内容。</p>
              <button class="btn" onclick={() => frozen && download(frozen.recovery.source, "original")}>下载工程包原文</button>
            </div>
          {/if}
          <p>按非负连续活动量求最小成本，沿用模型声明的单位，不自动换算。</p>
          {#if preview.model.assumptions.length}
            <div class="notes"><strong>模型假设</strong><p>{preview.model.assumptions.join("\n")}</p></div>
          {/if}
          {#if approximate}
            <label class="consent">
              <input type="checkbox" bind:checked={accepted} disabled={!!phase} onchange={discardResult} />
              我接受此模型列出的近似假设
            </label>
          {/if}
          <div class="controls">
            <label>求解方式
              <select bind:value={method} onchange={discardResult} disabled={!!phase || !preview.available_solvers.length}>
                {#each preview.available_solvers as solver, i}
                  <option value={solver}>全量 · {solverNames[solver] ?? solver}{i === 0 ? "（默认）" : ""}</option>
                {:else}
                  <option value="">当前构建没有可用后端</option>
                {/each}
                {#if preview.available_solvers.includes("highs")}
                  <option value="column-generation">列生成 · HiGHS</option>
                {/if}
              </select>
            </label>
            <button class="btn primary" disabled={!canSolve} onclick={solve}>{solution ? "重新求解" : "求解"}</button>
          </div>
        </section>
        {#if solution}
          <section class="result" aria-label="求解结果">
            <strong><label>最小成本 <output>{solution.cost}</output></label> <span>{solution.model.cost_unit}</span></strong>
            <span>最大违例 {solution.max_violation}</span>
            <span>{solverNames[solution.solver] ?? solution.solver} · {solution.method === "column-generation" ? "列生成" : "全量"}</span>
            <span>已提交 {solution.submitted} 列</span>
            {#if solution.pricing_passes}<span>定价 {solution.pricing_passes} 轮</span>{/if}
          </section>
          {#if solution.export?.status === "ready"}
            {@const file = solution.export}
            <details class="notes native">
              <summary>{file.title}</summary>
              <p>{file.details.join("\n")}</p>
              <button class="btn" onclick={() => download(file.json, "plan")}>下载结果 JSON</button>
              <textarea class="source-text" rows="5" readonly aria-label="原生结果 JSON" value={file.json}
                onfocus={e => e.currentTarget.select()}></textarea>
            </details>
          {:else if solution.export?.status === "unavailable"}
            <p class="warn">无法导出原生结果。{solution.export.reason}</p>
          {/if}
        {/if}
        {#if loaded && preview.model.cost_unit === "factory-cost" && phase !== "editing"}
          {#key loaded}
            <ActivityExchange source={loaded} {rowUnits} {bound} disabled={!!phase}
              allowApproximate={approximate && accepted} />
          {/key}
        {/if}
        <nav aria-label="模型数据">
          {#if solution}
            <button aria-pressed={view === "usage"} onclick={() => select("usage")}>非零活动 · {solution.activities.length}</button>
          {/if}
          <button aria-pressed={view === "activities"} onclick={() => select("activities")}>活动净列</button>
          <button aria-pressed={view === "rows"} onclick={() => select("rows")}>{solution ? "约束校验" : "约束行"}</button>
        </nav>
        <div class="filter">
          <input type="search" aria-label="筛选模型数据" placeholder="按标识或单位筛选" bind:value={search} oninput={() => page = 1} />
          <span>共 {filtered.length} 条</span>
          {#if pages > 1}
            <div class="pages">
              <button class="btn" disabled={page === 1} onclick={() => page--}>上一页</button>
              <label>
                <input type="number" aria-label="定位页码" min="1" max={pages} value={page}
                  onchange={e => goToPage(e.currentTarget)} /> / {pages} 页
              </label>
              <button class="btn" disabled={page === pages} onclick={() => page++}>下一页</button>
            </div>
          {/if}
        </div>
        {#if view === "activities"}
          <p>每单位活动的净系数已合并同一行的贡献。正数增加行用量，负数减少行用量。</p>
        {:else if view === "rows" && solution}
          <p>残差为实际值减去界限。违例只计超出允许范围的部分，均使用本行单位。</p>
        {/if}
        <table>
          <thead>
            <tr>
              <th scope="col">{view === "rows" ? "约束标识" : "活动标识"}</th>
              <th scope="col">单位</th>
              {#if view === "activities"}
                <th scope="col">单位成本</th><th scope="col" class="terms">净系数 · 约束标识 · 行单位</th>
              {:else if view === "usage"}
                <th scope="col">活动量</th><th scope="col">单位成本</th><th scope="col">成本</th>
              {:else}
                <th scope="col">界限</th>
                {#if solution}<th scope="col">实际值</th><th scope="col">残差</th><th scope="col">违例</th>{/if}
              {/if}
            </tr>
          </thead>
          <tbody>
            {#each visible as row (row.id)}
              <tr>
                <th scope="row">{row.id}</th>
                <td data-label="单位">{row.unit}</td>
                {#if "terms" in row}
                  <td data-label="单位成本">{row.cost}</td>
                  <td class="terms" data-label="净系数">
                    <pre>{row.terms.map(t => signed(t.rate) + "  " + t.row + "  " + rowUnits.get(t.row)).join("\n") || "—"}</pre>
                  </td>
                {:else if "amount" in row}
                  <td data-label="活动量">{row.amount}</td>
                  <td data-label="单位成本">{row.unit_cost}</td>
                  <td data-label="成本">{row.cost}</td>
                {:else}
                  <td data-label="界限">{bound(row.bound)}</td>
                  {#if "total" in row}
                    <td data-label="实际值">{row.total}</td>
                    <td data-label="残差">{signed(row.residual)}</td>
                    <td data-label="违例">{row.violation}</td>
                  {/if}
                {/if}
              </tr>
            {/each}
          </tbody>
        </table>
        {#if !visible.length}<p class="empty">{query ? "没有匹配的记录" : "没有记录"}</p>{/if}
      {/if}
    </div>
  </div>
</dialog>

{#if confirmation}
  <dialog class="discard" aria-label="确认舍弃更改" use:show {...keepBackdrop}
    oncancel={e => { e.preventDefault(); keep(); }}>
    <h3>确认舍弃更改</h3>
    <p>{confirmation.message}</p>
    <div class="controls">
      <button class="btn" onclick={keep}>取消</button>
      <button class="btn danger" onclick={discard}>{confirmation.label}</button>
    </div>
  </dialog>
{/if}

<style>
  dialog {
    width: min(1050px, 96vw); max-width: 98vw; max-height: 94vh; padding: 0;
    color: var(--text); background: var(--panel); border: 1px solid var(--line-strong);
    border-radius: 12px; box-shadow: var(--shadow-strong); overflow: hidden;
  }
  dialog::backdrop { background: var(--backdrop); }
  .discard { width: min(390px, 90vw); box-sizing: border-box; padding: 18px; overflow-wrap: anywhere; }
  .discard p { line-height: 1.6; }
  .discard .controls { justify-content: flex-end; margin: 16px 0 0; }
  .catalog { display: flex; flex-direction: column; max-height: calc(94vh - 2px); font-size: 13px; }
  header, .source, .summary, .controls, label, .progress, .result, nav, .filter, .pages {
    display: flex; align-items: center; flex-wrap: wrap; gap: 8px 12px;
  }
  header { padding: 12px 18px; border-bottom: 1px solid var(--line); }
  h2, h3, p, pre { margin: 0; }
  h2 { font-size: 16px; font-weight: 600; margin-right: auto; }
  h3 { font-size: 16px; margin-bottom: 6px; }
  header .ghost { font-size: 19px; padding: 0 8px; }
  .content { min-height: 0; overflow: auto; padding: 16px 20px 22px; overflow-wrap: anywhere; }
  .source, .summary, .filter, p { color: var(--muted); font-size: 12px; }
  .loader { display: flex; align-items: center; flex-wrap: wrap; gap: 6px 14px; margin-bottom: 12px; }
  .loader label { min-width: 0; max-width: 100%; }
  .loader p { flex: 1 1 240px; }
  .loader code { color: var(--text); }
  .source { justify-content: space-between; margin-bottom: 12px; }
  .source strong { white-space: nowrap; overflow: hidden; text-overflow: ellipsis; }
  .source-text { width: 100%; resize: vertical; margin: 6px 0; padding: 10px; box-sizing: border-box;
    border: 1px solid var(--line); background: var(--input-bg); color: var(--text); font: 12px/1.5 var(--mono); }
  .progress, .error { margin: 10px 0; }
  .error { color: var(--danger); white-space: pre-wrap; }
  .empty { padding: 6vh 0; text-align: center; }
  .empty p { margin-top: 6px; }
  .empty .btn { margin-top: 16px; max-width: 100%; white-space: normal; overflow-wrap: anywhere; }
  .notes, .result { padding: 10px 12px; margin: 12px 0; background: var(--panel-elev); border-radius: 6px; }
  .notes p { margin-top: 4px; white-space: pre-wrap; overflow: auto; max-height: 20vh; }
  .native summary { cursor: pointer; font-weight: 600; }
  .native p { margin: 8px 0; line-height: 1.65; }
  .warn, .consent { color: var(--warn); }
  select, input[type="search"], input[type="number"] {
    height: 32px; padding: 5px 8px; min-width: 0; max-width: 100%;
    background: var(--input-bg); border: 1px solid var(--line-strong); border-radius: 5px;
  }
  input[type="number"] { width: 80px; }
  .controls { margin: 12px 0; }
  .result { background: var(--accent-dim); }
  .result strong { color: var(--accent); font-size: 15px; }
  .result label { display: inline; }
  nav { gap: 14px; border-bottom: 1px solid var(--line); }
  nav button {
    cursor: pointer; border: none; border-bottom: 2px solid transparent;
    background: transparent; padding: 8px 0; color: var(--muted);
  }
  nav button[aria-pressed="true"] { border-color: var(--accent); color: var(--accent); }
  .filter { margin: 12px 0 8px; }
  .pages { margin-left: auto; }
  table { width: 100%; margin-top: 10px; border-collapse: collapse; table-layout: fixed; }
  th, td { padding: 8px 10px; border-bottom: 1px solid var(--line); text-align: right; vertical-align: top; }
  th:first-child { text-align: left; width: 28%; }
  thead { color: var(--muted); font-size: 12px; background: var(--panel-elev); }
  tbody { font: 12px/1.6 var(--mono); }
  tbody th { font-weight: 500; }
  tbody tr:hover { background: var(--panel-elev); }
  .terms { text-align: left; width: 42%; }
  pre { font: inherit; white-space: pre-wrap; max-height: 10em; overflow: auto; }
  @media (max-width: 670px) {
    header, .content { padding: 12px; }
    .pages { margin-left: 0; }
    table, tbody, tr { display: block; }
    thead { display: none; }
    tr { padding: 8px 0; border-top: 1px solid var(--line); }
    tbody th:first-child { display: block; width: auto; color: var(--accent); }
    tbody th, td { padding: 2px 0; border: 0; }
    td, td.terms { display: grid; grid-template-columns: 70px minmax(0, 1fr); width: 100%; }
    td::before { content: attr(data-label); text-align: left; font-family: var(--sans); color: var(--muted); }
  }
</style>
