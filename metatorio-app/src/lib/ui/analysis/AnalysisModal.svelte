<script lang="ts">
  import { guardWindow } from "$lib/documents/exit.svelte";
  import { deviceCatalogs } from "$lib/catalog";
  import { factorioEnabled } from "$lib/runtime/games.svelte";
  import { onMount, untrack } from "svelte";
  import { SvelteSet } from "svelte/reactivity";
  import { diagnosticFrom } from "../../diagnostic";
  import { sourceKey } from "../../flow-key";
  import { richTextPlain } from "../../rich-text";
  import { analyzeFactory, cancelAnalysis, onAnalysisProgress, recipeQuoteWindow } from "../../runtime/client";
  import { runtime } from "../../runtime/store.svelte";
  import { scopeMessage } from "../../runtime/scope";
  import { inspectionValue } from "../../runtime/project-settings";
  import type {
    AnalysisProgress, AnalysisRequest_Deserialize as Request,
    Budget_Serialize as Budget, Indicator_Serialize as Indicator, LinearIndicator_Serialize as Definition,
  } from "../../runtime/bindings";
  import { createBackdropClose } from "../modal-backdrop";
  import { underflowed } from "../input";
  import { budgetText, metricChoice, metricLabel, validateBudget } from "./analysis";
  import Frontier from "./Frontier.svelte";
  import LinearIndicators from "./LinearIndicators.svelte";
  import PlanningNotices from "../PlanningNotices.svelte";
  import RecipeLoss from "./RecipeLoss.svelte";
  import QuoteWindow from "./QuoteWindow.svelte";

  type Mode = "frontier" | "recipe-loss";
  type Publication = Awaited<ReturnType<typeof analyzeFactory>>;
  let { mode = $bindable(), close, onRevealMechanic }: {
    mode: Mode | null; close: () => void; onRevealMechanic?: (id: number) => void;
  } = $props();

  const project = $derived(runtime.selectedProject!);
  const universe = $derived(runtime.selectedUniverse);
  const factory = $derived(runtime.selectedScope!);
  const name = (kind: string, id: string) => richTextPlain(runtime.localizedName(kind, id));
  const active = $derived(factory.mechanics.filter(row => row.enabled).length);
  let scope = $state<"current" | "quotes" | "all">(untrack(() => active === 0 && factorioEnabled("candidates") ? "all" : "current"));
  const candidates = $derived(scope === "all");
  const quotes = $derived(scope === "quotes" && mode === "recipe-loss");
  const canPage = $derived(mode === "recipe-loss" && scope !== "current");
  let x = $state<Indicator>("cost");
  let y = $state<Indicator>("power");
  // Compare and commit against the draft's starting point, even if a newer
  // document arrives while the request is in flight.
  let expected = $state.raw<Budget[]>(untrack(() => $state.snapshot(factory.budgets ?? [])));
  let draftGuard = untrack(() => runtime.captureEdit(project.id));
  let review = $state(false);
  let budgets = $state<Budget[]>(untrack(() => structuredClone(expected)));
  // Number inputs expose an incomplete exponent as the *same* empty value
  // as a deliberate clear. Keep the DOM validity separate from the wire data.
  const invalidFields = new SvelteSet<HTMLInputElement>();
  function trackBudgetField(field: HTMLInputElement, set: (value: number | null) => void) {
    function check() {
      if (field.validity.badInput || underflowed(field)) {
        invalidFields.add(field);
        return;
      }
      invalidFields.delete(field);
      // Keep the last valid value if this input unmounts on a mode change.
      set(field.value === "" ? null : field.valueAsNumber);
    }
    field.addEventListener("input", check);
    return { destroy() {
      field.removeEventListener("input", check);
      invalidFields.delete(field);
    } };
  }
  let imported = $state.raw<Definition[]>([]);
  let reading = $state(false);
  const definitions = $derived.by(() => {
    const items = new Map(imported.map(m => [m.id, m]));
    for (const { metric } of factory.budgets ?? []) {
      if (typeof metric === "object" && metric.linear) items.set(metric.linear.id, metric.linear);
    }
    return Array.from(items.values());
  });
  function choose(m: Definition) {
    if (!definitions.some(d => d.id === m.id)) imported = [...imported, m];
    if (typeof x !== "object" || x.linear?.id !== m.id) y = { linear: m };
  }
  let budget = $state(48);
  let tolerance = $state(1e-6);
  let running = $state(false);
  let commit = $state<"budgets" | "frontier">();
  const saving = $derived(commit != null);
  const locked = $derived(saving || reading);
  let progress = $state.raw<AnalysisProgress>();
  let publication = $state.raw<Publication>();
  const report = $derived(publication?.report);
  let quoteRecipe = $state<string | null>(null);
  let error = $state("");
  let hint = $state("");
  let runId = "";
  let previousQuery: readonly unknown[] | undefined;
  // Snapshot reconciliation retains unchanged branches. Include planning separately:
  // candidate policies can change without affecting an ordinary factory solve.
  const settings = $derived(project.settings);
  const planning = $derived(project.planning);
  // Inspection edits replace the scope object, but cannot affect budgets,
  // prices or candidate policies. Compare branch references, never all rows.
  let planKeys: readonly unknown[] = [];
  const plan = $derived.by(() => {
    const { inspection_settings, ...source } = factory;
    const keys = Object.entries(source).flat();
    if (!sameKeys(planKeys, keys)) planKeys = keys;
    return planKeys;
  });
  const limits = $derived(factory.budgets);
  const inspections = $derived(runtime.inspectionCatalog.flatMap(control => [
    control.field, inspectionValue(control, project.inspection_settings, factory.inspection_settings),
  ]));
  const owner = $derived(runtime.selectedAddress!);
  const version = $derived(runtime.analysisVersion(owner));
  const game = $derived.by(() => {
    void runtime.prototypeKey;
    return runtime.captureEdit(project.id).context_generation;
  });
  const context = $derived(runtime.effectiveContextId);
  const inputs = $derived({ plan, limits, settings, planning, version, context, game });
  let previousInputs = untrack(() => inputs);
  let disposed = false;
  // Definitions are immutable here. Imports and refreshed snapshots replace
  // them, including when the same ID arrives with different terms. Avoid
  // walking thousands of reactive terms for every keystroke in a limit.
  const definitionKeys = new WeakMap<Definition, string>();
  function metricKey(metric: Indicator) {
    if (typeof metric === "object" && metric.supply)
      return sourceKey(metric.supply.flow, metric.supply.location ?? undefined);
    if (typeof metric !== "object" || !metric.linear) return JSON.stringify(metric);
    let key = definitionKeys.get(metric.linear);
    if (key === undefined) {
      key = JSON.stringify(metric);
      definitionKeys.set(metric.linear, key);
    }
    return key;
  }
  function budgetKeys({ metric, ...limits }: Budget) {
    return [metricKey(metric), JSON.stringify(limits)];
  }
  function sameKeys(a: readonly unknown[], b: readonly unknown[]) {
    return a.length === b.length && a.every((value, i) => value === b[i]);
  }
  const draftKeys = $derived(budgets.flatMap(budgetKeys));
  const baselineKeys = $derived(expected.flatMap(budgetKeys));
  const modified = $derived(!sameKeys(draftKeys, baselineKeys));
  guardWindow(() => ({
    unsaved: modified || invalidFields.size ? ["工厂优化分析 · 预算草稿"] : [],
    writing: saving,
  }));
  const activeQuery = $derived(mode === "frontier"
    ? [mode, scope, metricKey(x), metricKey(y), budget, tolerance, invalidFields.size, ...draftKeys, ...inspections]
    : [mode, scope]);
  const validation = $derived.by(() => {
    if (invalidFields.size) return "预算或罚值输入不完整，或数值超出可表示范围";
    for (const [i, b] of budgets.entries()) {
      const issue = validateBudget(b);
      if (issue) return `预算 ${i + 1} · ${issue}`;
    }
    if (budgets.some(b => b.penalty != null) && budgets.some(b => b.metric === "cost" && b.min != null)) {
      return "有软预算时总成本只能设置上限，避免虚增超限罚值";
    }
    return "";
  });
  const problem = $derived(mode !== "frontier" ? "" : validation ||
    (metricKey(x) === metricKey(y) ? "请选择两个不同的指标" :
    budgets.some(b => b.penalty != null) && x !== "cost" && y !== "cost" ? "软预算需要把总成本设为一个指标" :
    !Number.isInteger(budget) || budget < 4 || budget > 512 ? "求解次数上限应为 4–512 的整数" :
    budget < 6 && x !== "cost" && y !== "cost" ? "不含总成本时至少需要 6 次求解（含折点成本复算）" :
    !(tolerance >= 1e-10 && tolerance <= 0.05) ? "相对容差范围为 1e-10 至 0.05" : ""));

  const options = $derived.by(() => {
    const groups = new Map<string, Map<string, { metric: Indicator; label: string }>>();
    const added = new Set<string>();
    function add(group: string, metric: Indicator) {
      const key = metricKey(metric);
      if (added.has(key)) return;
      added.add(key);
      if (!groups.has(group)) groups.set(group, new Map());
      groups.get(group)!.set(key, { metric, label: metricLabel(metric, name) });
    }
    for (const key of ["cost", "external-cost", "power", "machines"] as const) add("工厂", key);
    add("工厂", { pollution: "pollution" });
    const index = runtime.catalogIndex;
    for (const entry of index?.entries ?? []) {
      if (entry.kind === "airborne-pollutant") add("工厂", { pollution: entry.name });
    }
    for (const i of factory.external_inputs) add("手动外供", { supply: { location: i.location ?? null, flow: i.flow } });
    for (const {flow, location} of runtime.implicitSources)
      add("隐式外供", { supply: { location: location ?? null, flow } });
    for (const { mechanic: m } of factory.mechanics) {
      const { machine } = m;
      if (machine) add("工厂设备", { machine });
    }
    for (const machine of index?.process_menu?.machines ?? []) add("单种设备", { machine });
    for (const entry of index?.entries ?? []) {
      if (!deviceCatalogs.has(entry.kind)) continue;
      for (const quality of index?.qualities ?? ["normal"]) {
        add("单种设备", { machine: { id: entry.name, quality } });
      }
    }
    for (const linear of definitions) add("线性指标", { linear });
    for (const b of factory.budgets ?? []) add("已有约束", b.metric);
    return groups;
  });

  function dismiss() { if (!saving) close(); }
  const backdrop = createBackdropClose(dismiss);
  function show(dialog: HTMLDialogElement) {
    dialog.showModal();
    return { destroy: () => dialog.close() };
  }

  function clear() {
    if (runId) void cancelAnalysis(runId).catch(() => {});
    runId = "";
    publication = undefined;
    quoteRecipe = null;
    running = false;
    progress = undefined;
    error = "";
    hint = "";
  }
  function cancel() {
    clear();
    hint = "已取消，未更改工厂。";
  }
  $effect(() => {
    const current = activeQuery;
    // Once handed to applyFrontier, the handle belongs to the transaction.
    // A display-only edit must not race it with cancelAnalysis.
    if (previousQuery && !sameKeys(previousQuery, current) && commit !== "frontier") clear();
    previousQuery = current;
  });

  // An MCP edit can arrive while the dialog is open. Do not leave a stale
  // price list visible or let an old budget draft silently replace new limits.
  function startDraft(keep = false) {
    error = "";
    draftGuard = runtime.captureEdit(project.id);
    expected = $state.snapshot(factory.budgets ?? []);
    if (!keep) budgets = structuredClone(expected);
    review = false;
  }

  function syncInputs(current: typeof inputs) {
    if (previousInputs === current) return;
    const changedGame = current.game !== previousInputs.game || current.context !== previousInputs.context
      || draftGuard.session !== runtime.captureEdit(project.id).session;
    const changedLimits = previousInputs.limits !== current.limits;
    const dirty = modified || !!invalidFields.size;
    previousInputs = current;
    clear();
    if (changedGame || changedLimits || !dirty) startDraft();
    else review = true;
    if (changedGame || changedLimits) imported = [];
    if (typeof x === "object" || typeof y === "object") {
      x = "cost";
      y = "power";
    }
    previousQuery = activeQuery;
    hint = changedGame ? "游戏数据已更换，已重新读取工厂预算。请重新分析。"
      : "工厂或规划偏好已更改，请核对预算后重新分析。";
  }

  $effect(() => {
    const current = inputs;
    // Success closes the dialog. On failure, save() refreshes the document
    // and handles all pending changes before displaying the original error.
    untrack(() => { if (!saving) syncInputs(current); });
  });

  async function analyze() {
    if (running || locked || problem || disposed || previousInputs !== inputs || (review && mode === "frontier")) return;
    clear();
    const id = crypto.randomUUID();
    const request: Request = {
      project: project.id,
      scope: owner.target,
      candidates,
      query: mode === "frontier" ? { frontier: { x, y, budgets, budget, tolerance } } : quotes ? "recipe-quotes" : "recipe-loss",
    };
    runId = id;
    await readReport(() => analyzeFactory(id, $state.snapshot(request)), null);
  }

  async function readWindow(offset: number, limit: number | null, recipe: string | null) {
    if (!canPage || running || locked || disposed || previousInputs !== inputs || !runId
      || !report?.result["recipe-loss"]?.quote_window) return;
    const id = runId;
    await readReport(async () => ({
      report: await recipeQuoteWindow(id, offset, limit, recipe), frontier_ticket: null,
    }), recipe, offset);
  }

  // All windows belong to one frozen analysis. Keep the last accepted
  // window on a read failure, never across a cancel, edit or new run.
  async function readReport(load: () => Promise<Publication>, recipe: string | null, offset = 0) {
    const id = runId, origin = inputs, query = activeQuery, revision = report?.revision;
    previousQuery = query;
    error = "";
    running = true;
    try {
      const next = await load();
      if (id !== runId || disposed) {
        void cancelAnalysis(id).catch(() => {});
        return;
      }
      const result = next.report;
      const prices = result.result["recipe-loss"], cursor = prices?.quote_window;
      if (origin !== inputs || !sameKeys(query, activeQuery) || result.revision < (origin.version?.since ?? 0)
        || (revision != null && (revision !== result.revision || !cursor))
        || (cursor && (!canPage || prices?.quotes !== quotes))) {
        clear();
        hint = "分析结果已过期，请重新分析。";
        return;
      }
      if (result.result.frontier && !next.frontier_ticket) {
        clear();
        error = "前沿预览缺少确认票据，请重新分析。";
        return;
      }
      if (prices && cursor) {
        const { total, limit } = cursor, count = prices.recipes.length;
        const complete = offset === 0 && count === total;
        if (!Number.isSafeInteger(total) || !Number.isSafeInteger(limit) || limit <= 0 || cursor.offset !== offset
          || (!complete && count !== Math.min(limit, total - offset))) {
          clear();
          error = "报价窗口范围无效，请重新分析。";
          return;
        }
      }
      quoteRecipe = recipe;
      publication = next;
    } catch (e) {
      if (id === runId) error = diagnosticFrom(e).message;
    } finally {
      if (id === runId) running = false;
    }
  }

  async function save(index?: number) {
    if (locked || running || disposed || review || validation || previousInputs !== inputs) return;
    const preview = publication;
    if (index != null && (!runId || !preview?.report.result.frontier?.points[index])) return;
    commit = index == null ? "budgets" : "frontier";
    error = "";
    hint = "";
    try {
      if (index != null) {
        if (!preview?.frontier_ticket) return;
        const id = runId;
        // The host consumes this exact preview. A rejected old ticket must
        // never cancel a newer analysis by the caller-supplied name.
        runId = "";
        await runtime.applyFrontier(id, preview.frontier_ticket, index, expected);
      } else {
        const action = { "set-budgets": { budgets: $state.snapshot(budgets), expected } };
        await runtime.send(scopeMessage(owner, action), draftGuard);
      }
      if (!disposed) close();
    } catch (e) {
      const diagnostic = diagnosticFrom(e);
      let message = diagnostic.message;
      try {
        await runtime.refresh();
      } catch (refreshError) {
        message += `。刷新工厂失败，${diagnosticFrom(refreshError).message}`;
      }
      if (!disposed) {
        // A submitted frontier handle may already have been consumed.
        if (index != null) clear();
        syncInputs(inputs);
        // An edit generation can advance without changing the solve or
        // the budget bytes (e.g. rename + undo). Keep the draft for review,
        // but never retry the rejected guard or silently renew it.
        if (diagnostic.code === "stale-edit" && modified) {
          clear();
          review = true;
        }
        error = message;
      }
    } finally {
      commit = undefined;
    }
  }

  onMount(() => {
    const stop = onAnalysisProgress(p => { if (runId === p.run_id) progress = p; }).catch(() => undefined);
    // Full enumeration can be expensive. Start it only on an explicit click.
    if (!candidates) void analyze();
    return () => {
      disposed = true;
      clear();
      void stop.then(unlisten => unlisten?.());
    };
  });

  function switchMode(next: Mode) {
    if (mode === next || locked) return;
    clear();
    if (scope === "quotes") scope = "current";
    mode = next;
    if (!candidates) void analyze();
  }
</script>

{#snippet indicator(label: string, value: Indicator, set: (m: Indicator) => void)}
  <select aria-label={label} value={metricKey(value)}
    onchange={e => {
      for (const group of options.values()) {
        const option = group.get(e.currentTarget.value);
        if (option) { set(metricChoice(option.metric)); break; }
      }
    }}>
    {#each options as [group, entries]}
      <optgroup label={group}>
        {#each entries as [key, item]}
          <option value={key}>{item.label}</option>
        {/each}
      </optgroup>
    {/each}
  </select>
{/snippet}

<dialog aria-label="工厂优化分析" use:show {...backdrop} oncancel={e => { e.preventDefault(); dismiss(); }}>
  <div class="analysis">
    <header>
      <nav aria-label="分析方式">
        <button aria-pressed={mode === "frontier"} disabled={locked} onclick={() => switchMode("frontier")}>帕累托前沿</button>
        <button aria-pressed={mode === "recipe-loss"} disabled={locked} onclick={() => switchMode("recipe-loss")}>配方亏模度</button>
      </nav>
      <span class="factory" title={factory.name}>{factory.name}</span>
      <button class="btn close" aria-label="关闭工厂分析" disabled={saving} onclick={dismiss}>×</button>
    </header>
    <div class="workspace">
      <fieldset class="toolbar" aria-label="分析设置" disabled={locked}>
        <div class="row">
          <label>机制范围
            <select aria-label="机制范围" bind:value={scope}>
              <option value="current">当前启用 · {active} 项</option>
              {#if factorioEnabled("candidates")}
                {#if mode === "recipe-loss"}
                  <option value="quotes">新增候选 · 沿用当前影子价</option>
                {/if}
                <option value="all">全部可达候选 · 重算最优解</option>
              {/if}
            </select>
          </label>
          {#if mode === "frontier"}
            <label>横轴 {@render indicator("横轴指标", x, m => x = m)}</label>
            <label>纵轴 {@render indicator("纵轴指标", y, m => y = m)}</label>
          {/if}
          {#if running}
            <button class="btn" onclick={cancel}>取消计算</button>
          {:else}
            <button class="btn primary" disabled={!!problem || (review && mode === "frontier")} onclick={analyze}>{report ? "重新计算" : "开始分析"}</button>
          {/if}
        </div>
        {#if mode === "frontier"}
          {#if review}
            <div class="row">
              <span>工厂输入已变化。已保留未保存的预算，请先核对草稿。</span>
              <button class="btn" onclick={() => startDraft(true)}>沿用预算草稿</button>
              <button class="btn" onclick={() => startDraft()}>读取工厂预算</button>
            </div>
          {/if}
          <details class="settings">
            <summary>预算与精度 · {budgets.length} 项约束{modified ? "（预览）" : ""} · 最多 {budget ?? "—"} 次求解 · 容差 {tolerance ?? "—"}</summary>
            <div class="row">
              <label>求解上限<input type="number" min="4" max="512" bind:value={budget} /></label>
              <label>相对容差<input type="number" min="1e-10" max="0.05" step="any" bind:value={tolerance} /></label>
              <button class="btn" onclick={() => budgets.push({ metric: "power", min: null, max: null, penalty: null })}>＋ 添加预算</button>
              {#if budgets.length}
                <button class="btn" onclick={() => budgets = []}>清空预览预算</button>
              {/if}
              {#if modified}
                <button class="btn" disabled={review || running || !!validation} onclick={() => save()}>仅保存预算并重算</button>
              {/if}
            </div>
            {#key inputs}
              <LinearIndicators {definitions} {name} processes={runtime.processes} bind:loading={reading} locked={saving || running} universe={!!universe}
                select={choose}
                addBudget={linear => budgets.push({ metric: { linear }, min: null, max: null, penalty: null })} />
            {/key}
            {#each budgets as b, i (b)}
              <div class="row limit">
                {@render indicator(`预算 ${i+1} 指标`, b.metric, m => b.metric = m)}
                <label>下限<input type="number" step="any" placeholder="不限" defaultValue={b.min} use:trackBudgetField={v => b.min = v} /></label>
                <label>上限<input type="number" step="any" placeholder="不限" defaultValue={b.max} use:trackBudgetField={v => b.max = v} /></label>
                <label>超限单价<input type="number" step="any" min="0" placeholder="硬约束" defaultValue={b.penalty} use:trackBudgetField={v => b.penalty = v} /></label>
                <button class="btn" aria-label={`删除预算 ${i+1}`} onclick={() => budgets.splice(i,1)}>删除</button>
              </div>
            {/each}
            <p>单价留空即不可超限。填写正数时，超出上下限的部分按单价计入总成本。仅保存预算会更新当前工厂，保留原有机制。</p>
          </details>
        {:else if factory.budgets?.length}
          <details>
            <summary>本次定价包含 {factory.budgets.length} 项已保存预算</summary>
            {#each factory.budgets as b}<p>{budgetText(b, name)}</p>{/each}
          </details>
        {/if}
        {#if quotes}
          <p>保留当前工厂和预算的最优解，只试算尚未启用的候选配置。负检验数提示可能改善，需用全部候选重算确认。缺少影子价格的流单独标出。</p>
        {:else if candidates}
          <p>按项目规划偏好枚举全部可达配置，启用严格供给。结果反映扩大候选集后的新最优解，枚举可能耗时较长。</p>
        {/if}
        {#if project.planning.ignore_surface_conditions}
          <p class="surface-warning">已开启“忽略表面条件”。候选可跨表面与地砖限制，实际建造需核对地点。可在项目规划偏好中关闭。</p>
        {/if}
        {#if problem}<p class="error" role="alert">{problem}</p>{/if}
        {#if error}<p class="error" role="alert">{error}</p>{/if}
        {#if hint && (error || problem)}<p role="status">{hint}</p>{/if}
      </fieldset>

      {#if report}
        <div class="meta">
          <span>{report.solver}</span>
          <span>{candidates && report.result["recipe-loss"]?.quote_window ? "求解模型 · " : ""}{report.variables} 变量 · {report.constraints} 约束</span>
          <span>{report.strict_source ? "严格供给" : "允许缺供"} · {report.strict_sink ? "严格消耗" : "允许剩余"}</span>
          <span>版本 {report.revision}</span>
        </div>
        <PlanningNotices notices={report.planning_notices} />
        {#if report.result.frontier}
          <Frontier result={report.result.frontier} {x} {y} {budgets} {name} {candidates} {saving} {reading} preserve={project.planning.preserve_existing_mechanics} apply={save} />
        {:else if report.result["recipe-loss"]}
          {@const prices = report.result["recipe-loss"]}
          {@const cursor = prices.quote_window}
          {@const partial = !!cursor && prices.recipes.length < cursor.total}
          {#if cursor}
            <QuoteWindow {cursor} {partial} count={prices.recipes.length} additional={prices.quotes} applied={quoteRecipe}
              {running} {cancel} load={readWindow} />
          {/if}
          {#key quoteRecipe}
            <RecipeLoss result={prices} {name} {partial}
              reveal={scope === "current" && onRevealMechanic ? (id: number) => {
                if (previousInputs !== inputs || disposed) return;
                close();
                onRevealMechanic?.(id);
              } : undefined} />
          {/key}
        {/if}
      {:else if running}
        <div class="empty" role="status">
          <strong>{quotes && progress?.step === 2 ? "正在试算新增候选…" : progress?.budget ? `正在求解 ${progress.step} / ${progress.budget}` : "正在准备候选与约束…"}</strong>
          <progress max={progress?.budget || 1} value={progress?.budget ? progress.step : undefined}></progress>
        </div>
      {:else if !problem && !error}
        <div class="empty">
          <strong>{hint || (mode === "frontier" ? "比较满足相同目标的连续生产方案" : "用当前目标、供需和预算为配方定价")}</strong>
          <p>{mode === "frontier" ? "两项指标均取最小值。计算后可对比折点并选择方案。" : "查看每种配置的检验数，追溯投入、联产、能耗和预算价格。"}</p>
        </div>
      {/if}
    </div>
  </div>
</dialog>

<style>
  dialog {
    padding: 0;
    width: min(1190px, 96vw);
    height: min(860px, 94vh);
    max-width: 98vw;
    max-height: 98vh;
    border: 1px solid var(--line-strong);
    border-radius: 12px;
    background: var(--panel);
    color: var(--text);
    box-shadow: var(--shadow-strong);
    overflow: hidden;
  }
  dialog::backdrop { background: var(--backdrop); }
  .analysis { display: flex; flex-direction: column; height: 100%; font-size: 13px; }
  header, nav, .row, .meta, label { display: flex; align-items: center; gap: 10px; }
  header { border-bottom: 1px solid var(--line); padding: 0 16px; }
  nav { gap: 18px; }
  nav button {
    border: 0;
    border-bottom: 2px solid transparent;
    background: transparent;
    padding: 15px 2px 13px;
    color: var(--muted);
    font-size: 15px;
    font-weight: 650;
    white-space: nowrap;
  }
  nav button[aria-pressed=true] { color: var(--accent); border-color: var(--accent); }
  nav button:hover { color: var(--text); }
  .factory { color: var(--muted); margin-left: auto; overflow: hidden; text-overflow: ellipsis; white-space: nowrap; }
  .close { font-size: 20px; line-height: 1; padding: 3px 8px; }
  .workspace { flex: 1; overflow: auto; padding: 14px 18px; }
  .toolbar { min-inline-size: 0; margin: 0; padding: 0 0 10px; border: 0; border-bottom: 1px solid var(--line); }
  .row, .meta { flex-wrap: wrap; }
  .row > .primary { margin-left: auto; }
  label { gap: 6px; color: var(--muted); white-space: nowrap; min-width: 0; }
  .analysis :global(input), .analysis :global(select) {
    background: var(--input-bg);
    border: 1px solid var(--line-strong);
    color: var(--text);
    border-radius: 5px;
    padding: 6px 8px;
    min-width: 0;
    max-width: 100%;
    height: 32px;
    font: inherit;
  }
  .analysis :global(select) { cursor: pointer; }
  .analysis :global(button:not(:disabled)) { cursor: pointer; }
  select { max-width: min(230px, 65vw) !important; }
  input { width: 94px; }
  .analysis :global(summary) { cursor: pointer; color: var(--accent); width: fit-content; }
  details { font-size: 12px; padding-top: 9px; }
  .settings[open] { display: grid; gap: 9px; }
  .settings .row { margin-top: 8px; }
  p, .meta { line-height: 1.6; color: var(--muted); font-size: 12px; margin: 8px 0 0; }
  .meta { margin: 8px 0 12px; gap: 4px 18px; }
  .surface-warning { color: var(--warn); }
  .error { color: var(--danger); overflow-wrap: anywhere; }
  .empty { padding: 10vh 0; text-align: center; }
  .empty strong { font-size: 16px; font-weight: 550; }
  progress { display: block; margin: 18px auto; width: min(380px, 90%); accent-color: var(--accent); }
  @media (max-width: 680px) {
    .workspace { padding: 12px; }
    header { padding: 0 10px; }
    nav { gap: 10px; }
    nav button { font-size: 13px; }
    .row > .primary { margin-left: 0; }
    .limit { padding: 7px; border: 1px solid var(--line); border-radius: 6px; }
  }
</style>
