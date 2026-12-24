<script lang="ts">
  import { onMount, untrack } from "svelte";
  import { universeView } from "../../mechanics/located";
  import { richTextPlain } from "../../rich-text";
  import { analyzeFactory, cancelAnalysis, onAnalysisProgress, universePreview } from "../../runtime/client";
  import { runtime } from "../../runtime/store.svelte";
  import type {
    AnalysisProgress, AnalysisReport_Serialize as Report, AnalysisRequest_Deserialize as Request,
    Budget_Serialize as Budget, Indicator_Serialize as Indicator, Resource_Serialize as Resource,
  } from "../../runtime/bindings";
  import { createBackdropClose } from "../modal-backdrop";
  import { budgetText, metricLabel, validateBudget } from "./analysis";
  import Frontier from "./Frontier.svelte";
  import RecipeLoss from "./RecipeLoss.svelte";

  type Mode = "frontier" | "recipe-loss";
  let { mode = $bindable(), close, onRevealMechanic }: {
    mode: Mode | null; close: () => void; onRevealMechanic?: (id: number) => void;
  } = $props();

  const project = $derived(runtime.selectedProject!);
  const universe = $derived(runtime.selectedUniverse);
  const factory = $derived(universe ? universeView(universe) : runtime.selectedFactory!);
  const name = (kind: string, id: string) => richTextPlain(runtime.localizedName(kind, id));
  const active = $derived(factory.mechanics.filter(row => row.enabled).length);
  let scope = $state<"current" | "quotes" | "all">(untrack(() => active === 0 ? "all" : "current"));
  const candidates = $derived(scope === "all");
  const quotes = $derived(scope === "quotes" && mode === "recipe-loss");
  let x = $state<Indicator>("cost");
  let y = $state<Indicator>("power");
  let budgets = $state<Budget[]>(untrack(() => $state.snapshot(factory.budgets ?? [])));
  let budget = $state(48);
  let tolerance = $state(1e-6);
  let sources = $state.raw<Resource[]>([]);
  let running = $state(false);
  let saving = $state(false);
  let progress = $state.raw<AnalysisProgress>();
  let report = $state.raw<Report>();
  let error = $state("");
  let hint = $state("");
  let runId = "";
  let previousQuery = "";
  let previousInputs = "";
  const inputs = $derived(JSON.stringify([project.context_id, project.settings, project.planning, universe ?? factory]));
  let disposed = false;
  const modified = $derived(JSON.stringify(budgets) !== JSON.stringify(factory.budgets ?? []));
  const activeQuery = $derived(JSON.stringify([mode, scope, mode === "frontier" && [x,y,budgets,budget,tolerance]]));
  const validation = $derived.by(() => {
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
    (JSON.stringify(x) === JSON.stringify(y) ? "请选择两个不同的指标" :
    budgets.some(b => b.penalty != null) && x !== "cost" && y !== "cost" ? "软预算需要把总成本设为一个指标" :
    !Number.isInteger(budget) || budget < 4 || budget > 512 ? "求解次数上限应为 4–512 的整数" :
    budget < 6 && x !== "cost" && y !== "cost" ? "不含总成本时至少需要 6 次求解（含折点成本复算）" :
    !(tolerance >= 1e-10 && tolerance <= 0.05) ? "相对容差范围为 1e-10 至 0.05" : ""));

  const options = $derived.by(() => {
    const groups = new Map<string, Map<string, { metric: Indicator; label: string }>>();
    const added = new Set<string>();
    function add(group: string, metric: Indicator) {
      const key = JSON.stringify(metric);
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
    if (universe) {
      for (const supply of sources) add("隐式外供", { supply });
    } else {
      for (const flow of runtime.implicitSourcesCache) add("隐式外供", { supply: { location: null, flow } });
    }
    for (const { mechanic: m } of factory.mechanics) {
      const machine = m.machine ?? m.generator ?? m.solar_panel ?? m.reactor ?? m.boiler;
      if (machine) add("工厂设备", { machine });
    }
    const kinds = new Set(["machine","mining-machine","offshore-pump","generator","boiler","reactor","solar-panel","fusion-generator","fusion-reactor"]);
    for (const entry of index?.entries ?? []) {
      if (!kinds.has(entry.kind)) continue;
      for (const quality of index?.qualities ?? ["normal"]) {
        add("单种设备", { machine: { id: entry.name, quality } });
      }
    }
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
    report = undefined;
    running = false;
    progress = undefined;
    error = "";
    hint = "";
  }
  $effect(() => {
    const current = activeQuery;
    if (previousQuery && previousQuery !== current) clear();
    previousQuery = current;
  });

  // An MCP edit can arrive while the dialog is open. Do not leave a stale
  // price list visible or let an old budget draft silently replace new limits.
  $effect(() => {
    const current = inputs;
    if (previousInputs && previousInputs !== current && !untrack(() => saving)) {
      clear();
      budgets = $state.snapshot(factory.budgets ?? []);
      previousQuery = untrack(() => activeQuery);
      hint = "工厂或规划偏好已更改，已更新预算。请重新分析。";
    }
    previousInputs = current;
    if (universe) {
      let valid = true;
      void universePreview(project.id, universe.id)
        .then(p => { if (valid) sources = p.sources; })
        .catch(() => { if (valid) sources = []; });
      return () => { valid = false; };
    }
  });

  async function analyze() {
    if (running || saving || problem || disposed) return;
    clear();
    previousQuery = activeQuery;
    const id = crypto.randomUUID();
    const request: Request = {
      project: project.id,
      scope: universe ? { universe: universe.id } : { factory: factory.id },
      candidates,
      query: mode === "frontier" ? { frontier: { x, y, budgets, budget, tolerance } } : quotes ? "recipe-quotes" : "recipe-loss",
    };
    runId = id;
    running = true;
    try {
      const result = await analyzeFactory(id, $state.snapshot(request));
      if (id !== runId || disposed) {
        void cancelAnalysis(id).catch(() => {});
        return;
      }
      report = result;
    } catch (e) {
      if (id === runId) error = String(e);
    } finally {
      if (id === runId) running = false;
    }
  }

  async function save(index?: number) {
    if (saving || running || disposed) return;
    saving = true;
    error = "";
    try {
      if (index != null) {
        await runtime.applyFrontier(runId, index);
        runId = "";
      } else {
        const action = { "set-budgets": { budgets: $state.snapshot(budgets) } };
        await runtime.send(universe
          ? { scope: "universe", action: { project: project.id, universe: factory.id, action } }
          : { scope: "factory", action: { project: project.id, factory: factory.id, action } });
      }
      close();
    } catch (e) {
      error = String(e);
    } finally {
      saving = false;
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
    if (mode === next || saving) return;
    clear();
    if (scope === "quotes") scope = "current";
    mode = next;
    if (!candidates) void analyze();
  }
</script>

{#snippet indicator(label: string, value: Indicator, set: (m: Indicator) => void)}
  <select aria-label={label} value={JSON.stringify(value)}
    onchange={e => {
      for (const group of options.values()) {
        const option = group.get(e.currentTarget.value);
        if (option) { set(option.metric); break; }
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
        <button aria-pressed={mode === "frontier"} onclick={() => switchMode("frontier")}>帕累托前沿</button>
        <button aria-pressed={mode === "recipe-loss"} onclick={() => switchMode("recipe-loss")}>配方亏模度</button>
      </nav>
      <span class="factory" title={factory.name}>{factory.name}</span>
      <button class="btn close" aria-label="关闭工厂分析" disabled={saving} onclick={dismiss}>×</button>
    </header>
    <div class="workspace">
      <div class="toolbar">
        <div class="row">
          <label>机制范围
            <select aria-label="机制范围" bind:value={scope} disabled={saving}>
              <option value="current">当前启用 · {active} 项</option>
              {#if mode === "recipe-loss"}
                <option value="quotes">新增候选 · 沿用当前影子价</option>
              {/if}
              <option value="all">全部可达候选 · 重算最优解</option>
            </select>
          </label>
          {#if mode === "frontier"}
            <label>横轴 {@render indicator("横轴指标", x, m => x = m)}</label>
            <label>纵轴 {@render indicator("纵轴指标", y, m => y = m)}</label>
          {/if}
          {#if running}
            <button class="btn" onclick={() => { clear(); hint = "已取消，未更改工厂。"; }}>取消计算</button>
          {:else}
            <button class="btn primary" disabled={!!problem || saving} onclick={analyze}>{report ? "重新计算" : "开始分析"}</button>
          {/if}
        </div>
        {#if mode === "frontier"}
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
                <button class="btn" disabled={saving || running || !!validation} onclick={() => save()}>仅保存预算并重算</button>
              {/if}
            </div>
            {#each budgets as b, i}
              <div class="row limit">
                {@render indicator(`预算 ${i+1} 指标`, b.metric, m => b.metric = m)}
                <label>下限<input type="number" step="any" placeholder="不限" bind:value={b.min} /></label>
                <label>上限<input type="number" step="any" placeholder="不限" bind:value={b.max} /></label>
                <label>超限单价<input type="number" step="any" min="0" placeholder="硬约束" bind:value={b.penalty} /></label>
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
        {#if problem || error}<p class="error" role="alert">{problem || error}</p>{/if}
      </div>

      {#if report}
        <div class="meta">
          <span>{report.solver}</span><span>{report.variables} 变量 · {report.constraints} 约束</span>
          <span>{report.strict_source ? "严格供给" : "允许缺供"} · {report.strict_sink ? "严格消耗" : "允许剩余"}</span>
          <span>版本 {report.revision}</span>
        </div>
        {#if report.result.frontier}
          <Frontier result={report.result.frontier} {x} {y} {budgets} {name} {candidates} {saving} preserve={project.planning.preserve_existing_mechanics} apply={save} />
        {:else if report.result["recipe-loss"]}
          <RecipeLoss result={report.result["recipe-loss"]} {name}
            reveal={scope === "current" && onRevealMechanic ? (id: number) => { close(); onRevealMechanic?.(id); } : undefined} />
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
  .toolbar { padding-bottom: 10px; border-bottom: 1px solid var(--line); }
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
