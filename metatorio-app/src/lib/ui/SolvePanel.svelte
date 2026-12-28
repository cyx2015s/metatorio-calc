<script module lang="ts">
  export const phaseLabels = {
    empty: "待设置目标",
    ready: "待规划",
    planning: "规划中",
    working: "求解中",
    failed: "求解失败",
    solved: "已求解",
    idle: "待求解",
  };
  export type SolvePhase = keyof typeof phaseLabels;
</script>

<script lang="ts">
  import { untrack } from "svelte";
  import type { ActiveClusterZone } from "$lib/cluster";
  import { factorioEnabled, factorioSelectable } from "$lib/runtime/games.svelte";
  import { diagnosticFrom } from "$lib/diagnostic";
  import { isEnergyFlow, isHeatFlow, presentFlow } from "$lib/dual-var";
  import { locationKey } from "$lib/mechanics/located";
  import { networkFlowKey, networkRate } from "$lib/mechanics/network";
  import { flowTraceActions, type FlowTraceHandler, type MechanicViewMode } from "$lib/mechanics/workspace";
  import { runtime } from "$lib/runtime/store.svelte";
  import type {
    DualVar,
    FlowTarget,
    Location,
    MechanicEntry,
    RuntimeDiagnostic,
    SolveResult,
    UniverseSolveResult,
  } from "$lib/runtime/types";
  import { budgetText, fmt } from "./analysis/analysis";
  import { richTextPlain } from "$lib/rich-text";
  import BuildingSummary, {
    aggregateBomBucket,
    unwrapBomEntries,
    type BomRawEntry,
  } from "./BuildingSummary.svelte";
  import DiagnosticView from "./DiagnosticView.svelte";
  import FactoryClusterSummary from "./FactoryClusterSummary.svelte";
  import FlowRef from "./FlowRef.svelte";
  import LocationIcon from "./LocationIcon.svelte";
  import ResourceTransactions from "./ResourceTransactions.svelte";
  import ResourceTransfers from "./ResourceTransfers.svelte";
  import QuickMenu from "./QuickMenu.svelte";

  interface SolveFlowRow {
    key: string;
    flowKey: string;
    flow: DualVar;
    location?: Location;
    amount: number;
  }

  let {
    solve,
    error = null,
    planHint = null,
    diagnostic = null,
    busy = false,
    phase,
    targets,
    onStartTarget,
    onEditTarget,
    onPlan,
    mechanics,
    solutions,
    activeTab = $bindable<"flows" | "bom" | "clusters">("flows"),
    onBlueprint,
    onReview,
    analysisOpen = $bindable(null),
    activeClusterZone = null,
    currentView = "list",
    onSelectClusterZone,
    onRevealMechanic,
    onRevealInList,
    onRevealInNetwork,
    onTraceFlow,
    onAddExternalInput,
    onAddTarget,
    onDisableStrictSink,
  }: {
    solve: SolveResult | UniverseSolveResult | null;
    error?: string | null;
    planHint?: string | null;
    diagnostic?: RuntimeDiagnostic | null;
    busy?: boolean;
    phase: SolvePhase;
    targets: FlowTarget[];
    onStartTarget?: () => void;
    onEditTarget?: (target: FlowTarget) => void;
    onPlan?: () => void;
    mechanics?: readonly BomRawEntry[];
    solutions?: ReadonlyMap<number, { amount: number; cost: number }>;
    activeTab?: "flows" | "bom" | "clusters";
    onBlueprint: () => void;
    onReview: () => void;
    analysisOpen?: "frontier" | "recipe-loss" | null;
    activeClusterZone?: ActiveClusterZone | null;
    currentView?: MechanicViewMode;
    onSelectClusterZone?: (zone: ActiveClusterZone | null) => void;
    onRevealMechanic?: (mechanicId: number) => void;
    onRevealInList?: (mechanicId: number) => void;
    onRevealInNetwork?: (mechanicId: number) => void;
    onTraceFlow: FlowTraceHandler;
    onAddExternalInput?: (flow: DualVar, location?: Location) => void;
    onAddTarget?: (flow: DualVar, location?: Location) => void;
    onDisableStrictSink?: () => void;
  } = $props();

  let showResiduals = $state(false);
  let clusterZoneCount = $state<number | null>(null);
  let clusterProvider = $state<string | null>(null);
  let groupOpen = $state({
    inputs: true,
    outputs: true,
    utilities: false,
  });

  const solution = $derived(solve?.status.status === "solved" ? solve.status : null);
  const failure = $derived(solve?.status.status === "not-solved" ? solve.status : null);
  const ordinaryFailure = $derived(solve && "factory" in solve && solve.status.status === "not-solved" ? solve.status : null);
  const locatedFailure = $derived(solve && "universe" in solve && solve.status.status === "not-solved" ? solve.status : null);
  const factorySolved = $derived(!!solution && !!solve && "factory" in solve);
  const budgets = $derived((runtime.selectedUniverse ?? runtime.selectedFactory)?.budgets ?? []);
  const budgetUsage = $derived(solve?.report?.budgets ?? []);
  const budgetName = (kind: string, id: string) => richTextPlain(runtime.localizedName(kind, id));
  const planning = $derived(phase === "planning");
  const errorDetail = $derived(error ? diagnostic ??
    (runtime.solveDiagnostic?.message === error ? runtime.solveDiagnostic : diagnosticFrom(error)) : null);
  const cost = $derived(solution?.cost ?? 0);
  const timeScale = $derived(runtime.selectedProject?.settings.time_scale ?? "seconds");
  // Equal costs and row counts do not identify a solved network.
  const solveKey = $derived.by(() => {
    const project = runtime.selectedProjectId, factory = runtime.selectedFactoryId;
    if (!factorySolved || project == null || factory == null) return "";
    void runtime.publicationVersion;
    const { session, context_generation } = runtime.captureEdit(project);
    const version = runtime.analysisVersion({ project, factory });
    return JSON.stringify([session, project, factory, context_generation, version?.since, solve?.revision]);
  });

  const effectiveSolutions = $derived.by(() => {
    if (solutions) return solutions;
    const list = solution?.mechanics ?? [];
    return new Map(
      list.map((m) => [m.mechanic, { amount: m.amount ?? NaN, cost: m.cost ?? NaN }] as const),
    );
  });

  const canShowBom = $derived(!!(mechanics && mechanics.length > 0));
  const canShowClusters = $derived(!!(factorySolved && runtime.selectedProjectId != null &&
    runtime.selectedFactoryId != null && factorioSelectable("network")));
  const currentTab = $derived(
    activeTab === "clusters" && canShowClusters
      ? "clusters"
      : activeTab === "bom" && canShowBom
        ? "bom"
        : "flows",
  );
  const ordinaryMechanics = $derived(
    canShowClusters && mechanics ? (mechanics as readonly MechanicEntry[]) : [],
  );

  $effect(() => {
    void solveKey;
    clusterZoneCount = null;
    untrack(() => onSelectClusterZone?.(null));
  });

  const buildings = $derived.by(() => {
    if (!mechanics?.length) return { count: 0, total: 0 };
    const entries = unwrapBomEntries(mechanics, effectiveSolutions);
    const rows = aggregateBomBucket(entries).buildings;
    return {
      count: rows.length || entries.length,
      total: rows.reduce((sum, row) => sum + row.ceil, 0),
    };
  });
  const bomCount = $derived(buildings.count);

  function isResidualFlow(flow: DualVar, amount: number): boolean {
    return isEnergyFlow(flow) ? Math.abs(amount) < 1e-3 : Math.abs(amount) < 1e-6;
  }

  function isUtilityFlow(flow: DualVar): boolean {
    return isEnergyFlow(flow) || (typeof flow !== "string" && "Pollution" in flow);
  }

  const rawRows = $derived.by((): SolveFlowRow[] => {
    const source = (solution?.flows ?? []).map(({ flow, amount }) => {
      const located = typeof flow === "object" && "location" in flow;
      return {
        flow: located ? flow.flow : flow,
        location: located ? flow.location : undefined,
        amount: amount ?? NaN,
      };
    });

    const seen = new Map<string, number>();
    const out: SolveFlowRow[] = [];
    for (const item of source) {
      if (!Number.isFinite(item.amount) || Math.abs(item.amount) <= 1e-12) continue;
      const base = `${locationKey(item.location)}|${networkFlowKey(item.flow)}`;
      const dup = seen.get(base) ?? 0;
      seen.set(base, dup + 1);
      out.push({
        flowKey: base,
        key: dup === 0 ? base : `${base}#${dup}`,
        flow: item.flow,
        location: item.location,
        amount: item.amount,
      });
    }
    return out;
  });

  const partitionedRows = $derived.by(() => {
    const inputs: SolveFlowRow[] = [];
    const outputs: SolveFlowRow[] = [];
    const utilities: SolveFlowRow[] = [];
    const residuals: SolveFlowRow[] = [];

    for (const row of rawRows) {
      if (isResidualFlow(row.flow, row.amount)) {
        residuals.push(row);
      } else if (isUtilityFlow(row.flow)) {
        utilities.push(row);
      } else if (row.amount < 0) {
        inputs.push(row);
      } else {
        outputs.push(row);
      }
    }

    const byAbsDesc = (a: SolveFlowRow, b: SolveFlowRow) =>
      Math.abs(b.amount) - Math.abs(a.amount);
    inputs.sort(byAbsDesc);
    outputs.sort(byAbsDesc);
    utilities.sort(byAbsDesc);
    residuals.sort(byAbsDesc);

    return {
      inputs,
      outputs,
      utilities,
      residuals,
      effectiveCount: inputs.length + outputs.length + utilities.length,
    };
  });

  const netPower = $derived(partitionedRows.utilities.reduce(
    (net, row) => row.flow === "Electricity" ? net + row.amount : net, 0,
  ));

  // 只对同一地点、品质、温度范围完全一致的流展示净产出，避免误把兼容流当成实测值。
  const targetRows = $derived.by(() => {
    const net = new Map<string, number>();
    for (const row of rawRows) {
      net.set(row.flowKey, (net.get(row.flowKey) ?? 0) + row.amount);
    }
    return targets.map((target) => ({
      ...target,
      net: net.get(locationKey(target.location) + "|" + networkFlowKey(target.flow)),
    }));
  });

  function signedRate(flow: DualVar, value: number | undefined | null) {
    if (value == null) return "—";
    return (value < 0 ? "−" : "") + networkRate(flow, value, timeScale);
  }

  const utilitySummary = $derived.by(() => {
    const rows = partitionedRows.utilities;
    if (rows.length === 0) return "";
    let netElectricity = 0;
    let hasElectricity = false;
    let netHeat = 0;
    let hasHeat = false;
    let pollutionCount = 0;

    for (const row of rows) {
      if (row.flow === "Electricity") {
        netElectricity += row.amount;
        hasElectricity = true;
      } else if (isHeatFlow(row.flow)) {
        netHeat += row.amount;
        hasHeat = true;
      } else if (typeof row.flow !== "string" && "Pollution" in row.flow) {
        pollutionCount += 1;
      }
    }

    const parts: string[] = [];
    if (hasElectricity && Math.abs(netElectricity) >= 1e-3) {
      parts.push(
        `电 ${netElectricity > 0 ? "+" : "-"}${networkRate("Electricity", netElectricity, timeScale)}`,
      );
    } else if (hasHeat && Math.abs(netHeat) >= 1e-3) {
      parts.push(`热 ${netHeat > 0 ? "+" : "-"}${networkRate("Heat", netHeat, timeScale)}`);
    }
    if (pollutionCount > 0) parts.push(`污染 ${pollutionCount}`);
    return parts.join(" · ");
  });

  const flowGroups = $derived(
    [
      {
        id: "inputs" as const,
        label: "净消耗与缺口",
        summary: "",
        rows: partitionedRows.inputs,
      },
      {
        id: "outputs" as const,
        label: "净产出与盈余",
        summary: "",
        rows: partitionedRows.outputs,
      },
      {
        id: "utilities" as const,
        label: "能源与污染",
        summary: utilitySummary,
        rows: partitionedRows.utilities,
      },
    ].filter((g) => g.rows.length > 0),
  );

  const canSuggest = $derived(factorioEnabled("recommend"));
  function showSuggestions(flow: DualVar, location?: Location) {
    if (canSuggest) onTraceFlow(flow, "suggest", location);
  }
</script>

{#snippet flowRow(row: SolveFlowRow, residual = false)}
  {@const info = presentFlow(row.flow, (kind, name) => runtime.localizedName(kind, name))}
  {@const rate = (row.amount < 0 ? "-" : row.amount > 0 ? "+" : "") + networkRate(row.flow, row.amount, timeScale)}
  <div class="row-item one-line result-row" class:residual-row={residual}>
    {#if row.location}<LocationIcon location={row.location} size={20} />{/if}
    <button
      type="button"
      class="result-value"
      disabled={!canSuggest}
      aria-label={(canSuggest ? "查看供需建议 · " : "") + info.description + " " + rate}
      aria-haspopup={canSuggest ? "dialog" : undefined}
      onclick={() => showSuggestions(row.flow, row.location)}
      oncontextmenu={(event) => {
        event.preventDefault();
        showSuggestions(row.flow, row.location);
      }}
    >
      <FlowRef
        flow={row.flow}
        grow
        nested
        showQualifiers={false}
        size={20}
        flowRate={row.amount}
        rateBasis="solution"
        hint={canSuggest ? "左键/右键查看供给与消耗建议" : undefined}
      />
      <strong
        class="mono amount"
        class:amount-pos={!residual && row.amount > 0}
        class:amount-neg={!residual && row.amount < 0}
      >{rate}</strong>
    </button>
    <QuickMenu label={`更多流量操作 · ${info.label}`} actions={() => flowTraceActions(onTraceFlow, row.flow, row.location, canSuggest)} />
  </div>
{/snippet}

<section class="panel solve-panel">
  <div class="solve-head">
    <div class="title">生产结果</div>
    {#if runtime.selectedScope?.mechanics.length && runtime.effectiveContextId}
      <button class="review" aria-haspopup="dialog" title="检查已启用设备与当前游戏数据的兼容性"
        onclick={onReview}>设备检查</button>
    {/if}
    <span class="chip" role="status" class:ok={phase === "solved"} class:warn={phase === "failed"}>
      {phaseLabels[phase]}
    </span>
  </div>

  {#if (runtime.selectedFactory || runtime.selectedUniverse) && runtime.effectiveContextId}
    <div class="analyses">
      <button class="btn" onclick={() => (analysisOpen = "frontier")} title="比较两个指标或编辑工厂预算">
        <svg viewBox="0 0 16 16" aria-hidden="true"><path d="M2 2v12h12M4 3l2.5 5L10 10l4 1"/></svg>
        帕累托前沿{#if budgets.length}<span>{budgets.length} 项预算</span>{/if}
      </button>
      <button class="btn" onclick={() => (analysisOpen = "recipe-loss")} title="查看工厂的影子价格与配方检验数">
        <svg viewBox="0 0 16 16" aria-hidden="true"><path d="M2 3h12M2 8h8M2 13h4"/></svg>
        配方亏模度
      </button>
    </div>
  {/if}

  {#if errorDetail}
    <div class="err-box" role="alert">
      <strong>{errorDetail.code.startsWith("auto-plan") ? "自动规划失败" : "求解失败"}</strong>
      {#if planHint}
        <div class="plan-hint">
          {planHint}
          {#if targets.length === 1 && onEditTarget}
            <button class="btn" onclick={() => onEditTarget(targets[0])}>更换目标</button>
          {/if}
          <details><summary>查看技术详情</summary><DiagnosticView diagnostic={errorDetail} /></details>
        </div>
      {:else}
        <DiagnosticView
          diagnostic={errorDetail}
          onFlowClick={canSuggest ? showSuggestions : undefined}
          {onAddExternalInput}
          {onAddTarget}
          {onDisableStrictSink}
        />
      {/if}
    </div>
  {/if}

  {#if phase === "empty" || phase === "ready"}
    <div class="next-step">
      {#if phase === "empty"}
        <strong>先设置生产目标</strong>
        <p>选择物品或流体并输入产量。规划完成后，这里会列出需要的设备、原料和净产出。</p>
        {#if onStartTarget}
          <button class="btn" onclick={onStartTarget}>选择目标产品</button>
        {/if}
      {:else}
        <strong>接下来选择生产方式</strong>
        <p>{factorioEnabled("plan") ? "自动规划会按目标挑选配方和机器。也可以用「添加机制」手动搭建生产线。" : "用「添加机制」选择生产方式，修改后会自动复算。"}</p>
        {#if onPlan}
          <button class="btn primary" onclick={onPlan}>自动规划</button>
        {/if}
        {#if failure?.no_provider.length}
          <details>
            <summary>查看当前缺少的供给（{failure.no_provider.length}）</summary>
            <DiagnosticView
              diagnostic={{
                code: "not-solved", message: "也可以从厂外提供这些物品。",
                no_provider: ordinaryFailure?.no_provider ?? [], no_consumer: [],
                located_no_provider: locatedFailure?.no_provider ?? [], flows: [],
              }}
              onFlowClick={canSuggest ? showSuggestions : undefined}
              {onAddExternalInput}
            />
          </details>
        {/if}
      {/if}
    </div>
  {:else if solution}
    <div class="cost-block">
      <div class="cost-head">
        <strong class="summary-title">{error || busy || planning ? "上次求解" : "生产概览"}</strong>
        {#if factorySolved && factorioSelectable("blueprint")}
          <button
            type="button"
            class="btn bp-trigger-btn"
            disabled={busy}
            title="为当前已求解工厂配置并生成 Factorio 2.1 蓝图"
            onclick={onBlueprint}
          >
            生成蓝图…
          </button>
        {/if}
      </div>
      <div class="metrics">
        <div title="每道工序分别向上取整后相加，不含插件塔和推荐蓄电器">
          <span>预计设备</span>
          <strong>{buildings.total.toLocaleString()} 台</strong>
        </div>
        <div>
          <span>{netPower > 0 ? "净供电" : "净用电"}</span>
          <strong>{networkRate("Electricity", netPower, timeScale)}</strong>
        </div>
      </div>
      {#if budgets.length && budgetUsage.length === budgets.length && !error && !busy && !planning}
        <details class="budget-usage" open>
          <summary>工厂预算 · {budgets.length} 项</summary>
          {#each budgets as budget, i}
            {@const usage = budgetUsage[i]}
            <div class:over={usage.charge! > 0}>
              <span>{budgetText(budget, budgetName)}</span>
              <strong>{fmt(usage.value)}{usage.tight ? " · 紧" : ""}</strong>
              {#if usage.charge! > 0}
                <span>超限 {fmt(usage.excess)} · 罚值 {fmt(usage.charge)}</span>
              {/if}
            </div>
          {/each}
        </details>
      {/if}
      {#if solve?.report && !error && !busy && !planning}
        {#if solve.report.supplies?.length}
          <ResourceTransactions label="实际外供" entries={solve.report.supplies} {timeScale} />
        {/if}
        {#if solve.report.disposals?.length}
          <ResourceTransactions label="实际处置" entries={solve.report.disposals} {timeScale} />
        {/if}
      {/if}
      <ResourceTransfers transfers={!error && !busy && !planning ? solve?.report?.transfers : undefined} {timeScale} />
      {#if targetRows.length && !error && !busy && !planning}
        <div class="target-report">
          {#each targetRows as target (target.id)}
            <div class="target-result">
              {#if target.location}<LocationIcon location={target.location} size={18} />{/if}
              <FlowRef flow={target.flow} size={22} grow showQualifiers={false} />
              <div class="rates">
                <span>目标 {signedRate(target.flow, target.amount)}</span>
                {#if target.net !== undefined}
                  <strong>净产出 {signedRate(target.flow, target.net)}</strong>
                {/if}
              </div>
            </div>
          {/each}
        </div>
      {/if}
      <div class="cost-note" title="包括机制、外供、处置和软预算费用。负费用表示收益。">
        总成本 <span class="mono cost-value">{cost !== 0 && Math.abs(cost) < 0.0005 ? fmt(cost) : cost.toFixed(3)}</span>
      </div>
    </div>

    {#if canShowBom || canShowClusters}
      <div
        class="solve-tabs"
        class:three-tabs={canShowBom && canShowClusters}
        role="tablist"
        aria-label="求解结果视图"
      >
        <button
          type="button"
          class="solve-tab"
          class:active={currentTab === "flows"}
          role="tab"
          aria-selected={currentTab === "flows"}
          onclick={() => (activeTab = "flows")}
        >
          <span>流平衡</span>
          <span class="tab-count mono">{partitionedRows.effectiveCount}</span>
        </button>
        {#if canShowBom}
          <button
            type="button"
            class="solve-tab"
            class:active={currentTab === "bom"}
            role="tab"
            aria-selected={currentTab === "bom"}
            onclick={() => (activeTab = "bom")}
          >
            <span>建筑清单</span>
            <span class="tab-count mono">{bomCount}</span>
          </button>
        {/if}
        {#if canShowClusters}
          <button
            type="button"
            class="solve-tab"
            class:active={currentTab === "clusters"}
            role="tab"
            aria-selected={currentTab === "clusters"}
            onclick={() => (activeTab = "clusters")}
          >
            <span>功能分区</span>
            {#if clusterZoneCount !== null}
              <span class="tab-count mono">{clusterZoneCount}</span>
            {/if}
          </button>
        {/if}
      </div>
    {:else}
      <div class="section-head">
        <span>总流平衡</span>
        <span class="count">{partitionedRows.effectiveCount} 条</span>
      </div>
    {/if}

    {#if currentTab === "clusters" && canShowClusters}
      <div class="tab-body">
        <FactoryClusterSummary
          projectId={runtime.selectedProjectId}
          factoryId={runtime.selectedFactoryId}
          bind:provider={clusterProvider}
          {solveKey}
          mechanics={ordinaryMechanics}
          activeZone={activeClusterZone}
          {currentView}
          onSelectZone={onSelectClusterZone}
          {onRevealMechanic}
          {onRevealInList}
          {onRevealInNetwork}
          onZoneCountChange={(count) => (clusterZoneCount = count)}
        />
      </div>
    {:else if currentTab === "bom" && canShowBom && mechanics}
      <div class="tab-body">
        <BuildingSummary
          {mechanics}
          solutions={effectiveSolutions}
          flows={rawRows}
          isUniverse={!!solve && 'universe' in solve}
          {timeScale}
        />
      </div>
    {:else}
      <div class="tab-body flow-groups">
        {#each flowGroups as group (group.id)}
          {@const open = groupOpen[group.id]}
          <div class="flow-group">
            <button
              type="button"
              class="group-toggle"
              aria-expanded={open}
              onclick={() => (groupOpen[group.id] = !groupOpen[group.id])}
            >
              <span class="chev">{open ? "▾" : "▸"}</span>
              <span class="group-title">{group.label}</span>
              {#if group.summary}
                <span class="group-summary mono">{group.summary}</span>
              {/if}
              <span class="count">{group.rows.length} 条</span>
            </button>
            {#if open}
              <div class="rows compact">
                {#each group.rows as row (row.key)}
                  {@render flowRow(row)}
                {/each}
              </div>
            {/if}
          </div>
        {:else}
          <div class="empty-hint">
            {partitionedRows.residuals.length > 0
              ? `无显著净流（已折叠 ${partitionedRows.residuals.length} 条浮点极微残差）`
              : "没有显著的机制净流量。"}
          </div>
        {/each}

        {#if partitionedRows.residuals.length > 0}
          <div class="residual-wrap">
            <button
              type="button"
              class="residual-toggle"
              aria-expanded={showResiduals}
              onclick={() => (showResiduals = !showResiduals)}
            >
              <span>{showResiduals ? "隐藏极微残差" : "显示极微残差"} ({partitionedRows.residuals.length})</span>
              <span class="residual-note">能量 &lt;1mW · 物料 &lt;1μ/s</span>
            </button>
            {#if showResiduals}
              <div class="rows compact residual-list">
                {#each partitionedRows.residuals as row (row.key)}
                  {@render flowRow(row, true)}
                {/each}
              </div>
            {/if}
          </div>
        {/if}
      </div>
    {/if}
  {:else if planning || busy}
    <div class="empty-hint" role="status">{planning ? "正在选择配方和机器…" : "正在更新生产结果…"}</div>
  {:else if !error && failure}
    <div class="err-box">
      <strong>{planHint ?? "未求解"}</strong>
      <DiagnosticView
        diagnostic={{
          code: "not-solved",
          message: failure.description,
          no_provider: ordinaryFailure?.no_provider ?? [],
          no_consumer: ordinaryFailure?.no_consumer ?? [],
          located_no_provider: locatedFailure?.no_provider,
          located_no_consumer: locatedFailure?.no_consumer,
          flows: [],
        }}
        onFlowClick={canSuggest ? showSuggestions : undefined}
        {onAddExternalInput}
        {onAddTarget}
        {onDisableStrictSink}
      />
    </div>
  {:else if !error}
    <div class="empty-hint">改动后会用现有机制重新求解。{#if factorioEnabled("plan")}需要重新选择配方时，请点「自动规划」。{/if}</div>
  {/if}
</section>

<style>
  .budget-usage { font-size: 12px; color: var(--muted); margin-top: 8px; }
  .budget-usage summary { cursor: pointer; }
  .budget-usage div { margin-top: 3px; display: flex; flex-wrap: wrap; justify-content: space-between; gap: 2px 6px; overflow-wrap: anywhere; }
  .budget-usage strong { font-family: var(--mono); color: var(--text); font-weight: 500; }
  .budget-usage .over, .budget-usage .over strong { color: var(--warn); }
  .analyses { display: flex; flex-wrap: wrap; gap: 5px; margin: 0 0 8px; }
  .analyses .btn { display: flex; align-items: center; justify-content: center; gap: 5px; flex: 1 0 auto; font-size: 12px; padding: 6px; }
  .analyses svg { width: 14px; height: 14px; fill: none; stroke: var(--accent); stroke-width: 1.6; }
  .analyses span { color: var(--accent); font-size: 11px; }
  .panel {
    padding: 14px 16px;
    background: transparent;
    border: 0;
    border-radius: 0;
    box-shadow: none;
    container-type: inline-size;
  }
  .solve-head, .section-head {
    display: flex;
    align-items: center;
    justify-content: space-between;
    gap: 8px;
  }
  .solve-head {
    flex-wrap: wrap;
    padding-bottom: 10px;
    border-bottom: 1px solid var(--line);
  }
  .review {
    margin-left: auto; padding: 3px 5px; font: inherit; font-size: 12px; cursor: pointer;
    border: 0; border-radius: 4px; background: transparent; color: var(--accent);
  }
  .review:hover { background: var(--card-hover); }
  .solve-head .title {
    margin-bottom: 0;
    font-size: 13px;
    font-weight: 700;
    letter-spacing: 0.04em;
  }
  .section-head {
    margin-top: 4px;
    padding-bottom: 6px;
    border-bottom: 1px solid var(--line);
    font-size: 12.5px;
    font-weight: 650;
    letter-spacing: 0.04em;
  }
  .cost-block {
    display: grid;
    gap: 4px;
    margin: 14px 0 14px;
    padding: 11px 13px;
    background: var(--panel-elev);
    border: 1px solid var(--line);
    border-left: 2px solid var(--accent);
    border-radius: var(--radius);
    box-shadow: var(--shadow-sm, var(--shadow));
  }
  .cost-head {
    display: flex;
    align-items: center;
    justify-content: space-between;
    gap: 8px;
  }
  .next-step {
    margin-top: 18px;
    line-height: 1.65;
    font-size: 13px;
  }
  .next-step p { margin: 6px 0 12px; color: var(--muted); }
  .next-step summary { cursor: pointer; color: var(--accent); }
  .metrics {
    display: grid;
    grid-template-columns: repeat(2, minmax(0, 1fr));
    gap: 8px;
    margin-block: 7px;
    font-size: 12px;
    color: var(--muted);
  }
  .metrics strong {
    display: block;
    color: var(--text);
    font-size: clamp(14px, 6cqw, 18px);
    font-variant-numeric: tabular-nums;
    overflow-wrap: anywhere;
  }
  .target-report {
    border-top: 1px solid var(--line);
    max-height: 168px;
    overflow-y: auto;
  }
  .target-result, .cost-note {
    display: flex;
    flex-wrap: wrap;
    align-items: center;
    gap: 5px;
    font-size: 12px;
    padding-block: 6px;
    border-bottom: 1px solid var(--line);
  }
  .rates {
    display: grid;
    margin-left: auto;
    text-align: right;
    color: var(--muted);
    font-size: 11px;
    font-variant-numeric: tabular-nums;
    overflow-wrap: anywhere;
  }
  .rates strong { color: var(--text); font-size: 12px; }
  .cost-note, .empty-hint {
    font-size: 12px;
    color: var(--muted);
    line-height: 1.55;
  }
  .cost-note {
    justify-content: space-between;
    padding-block: 4px 0;
    border: 0;
    overflow-wrap: anywhere;
  }
  .solve-tabs {
    display: grid;
    grid-template-columns: repeat(2, minmax(0, 1fr));
    gap: 3px;
    padding: 3px;
    margin-bottom: 10px;
    background: var(--panel-elev);
    border: 1px solid var(--line);
    border-radius: var(--radius-sm);
  }
  .solve-tabs.three-tabs {
    grid-template-columns: repeat(3, minmax(0, 1fr));
  }
  .solve-tab {
    display: inline-flex;
    align-items: center;
    justify-content: center;
    gap: 4px;
    min-width: 0;
    min-height: 32px;
    padding: 3px 5px;
    color: var(--muted);
    background: transparent;
    border: 0;
    border-radius: 3px;
    font-size: 11px;
    font-weight: 600;
    white-space: nowrap;
    cursor: pointer;
    transition: color var(--transition-fast, 120ms cubic-bezier(0.22, 1, 0.36, 1)),
      background-color var(--transition-fast, 120ms cubic-bezier(0.22, 1, 0.36, 1));
  }
  @container (max-width: 260px) {
    .solve-tabs.three-tabs .solve-tab {
      padding: 3px 4px;
      font-size: 12px;
    }
    .solve-tabs.three-tabs .tab-count {
      display: none;
    }
  }
  .solve-tab:hover {
    color: var(--text);
  }
  .solve-tab.active {
    color: var(--accent);
    background: var(--accent-dim);
    box-shadow: var(--shadow-sm, none);
  }
  .tab-count {
    padding: 0 5px;
    border-radius: 999px;
    background: var(--panel);
    border: 1px solid var(--line);
    color: var(--muted);
    font-size: 11px;
    line-height: 1.4;
  }
  .solve-tab.active .tab-count {
    color: var(--text);
    border-color: var(--line-strong);
  }
  .tab-body {
    min-width: 0;
  }
  .flow-groups {
    display: grid;
    gap: 10px;
  }
  .flow-group {
    display: grid;
    gap: 4px;
  }
  .group-toggle {
    display: flex;
    align-items: center;
    gap: 6px;
    width: 100%;
    padding: 4px 2px 5px;
    border: 0;
    border-bottom: 1px solid var(--line);
    background: transparent;
    color: var(--text);
    font: inherit;
    text-align: left;
    cursor: pointer;
  }
  .group-toggle:hover .chev {
    color: var(--text);
  }
  .chev {
    width: 9px;
    flex: 0 0 auto;
    color: var(--faint);
    font-size: 9px;
  }
  .group-title {
    flex: 1 1 auto;
    min-width: 0;
    overflow: hidden;
    text-overflow: ellipsis;
    white-space: nowrap;
    font-size: 12.5px;
    font-weight: 650;
  }
  .group-summary {
    flex: 0 0 auto;
    color: var(--muted);
    font-size: 11px;
    white-space: nowrap;
  }
  .count {
    flex: 0 0 auto;
    font-family: var(--mono);
    font-variant-numeric: tabular-nums;
    font-size: 11px;
    color: var(--faint);
    white-space: nowrap;
  }
  .mono {
    font-family: var(--mono);
    font-variant-numeric: tabular-nums;
  }
  .rows {
    display: grid;
    gap: 2px;
    margin-top: 2px;
  }
  .row-item {
    display: flex;
    align-items: center;
    gap: 5px;
    min-width: 0;
    padding: 3px 0;
  }
  .result-row {
    padding: 3px 2px;
    border-radius: var(--radius-sm);
    transition: background-color var(--transition-fast, 120ms cubic-bezier(0.22, 1, 0.36, 1));
  }
  .result-value {
    cursor: pointer;
    display: flex;
    align-items: center;
    gap: 5px;
    flex: 1;
    min-width: 0;
    min-height: 26px;
    padding: 0;
    border: 0;
    background: transparent;
    color: inherit;
    font: inherit;
    text-align: left;
  }
  .result-value:hover :global(.flow-name) { color: var(--accent); }
  .result-row:hover {
    background: var(--card-hover);
  }
  .residual-row {
    opacity: 0.72;
  }
  .amount {
    font-size: 12px;
    font-weight: 600;
    white-space: nowrap;
    flex: 0 0 auto;
  }
  .amount-pos { color: var(--ok); }
  .amount-neg { color: var(--text); }
  .residual-wrap {
    margin-top: 2px;
    padding-top: 6px;
    border-top: 1px dashed var(--line);
  }
  .residual-toggle {
    display: flex;
    align-items: center;
    justify-content: space-between;
    gap: 6px;
    width: 100%;
    padding: 4px 6px;
    color: var(--muted);
    background: var(--panel-elev);
    border: 1px solid var(--line);
    border-radius: var(--radius-sm);
    font-size: 11px;
    cursor: pointer;
    transition: color var(--transition-fast, 120ms cubic-bezier(0.22, 1, 0.36, 1)),
      border-color var(--transition-fast, 120ms cubic-bezier(0.22, 1, 0.36, 1));
  }
  .residual-toggle:hover {
    color: var(--text);
    border-color: var(--line-strong);
  }
  .residual-note {
    color: var(--faint);
    font-size: 11px;
    font-family: var(--mono);
  }
  .residual-list {
    margin-top: 6px;
  }
  .err-box {
    margin-top: 12px;
    padding: 10px 12px;
    color: var(--danger);
    background: var(--danger-dim);
    border: 1px solid var(--danger-line);
    border-left: 3px solid var(--danger);
    border-radius: var(--radius-sm);
    font-size: 11.5px;
    line-height: 1.5;
    overflow-wrap: anywhere;
  }
  .plan-hint { display: grid; gap: 8px; color: var(--text); }
  .plan-hint button { justify-self: start; }
  .plan-hint summary { color: var(--muted); cursor: pointer; }
  .err-box > strong {
    display: block;
    margin-bottom: 4px;
    font-size: 12px;
    font-weight: 700;
  }
  .empty-hint {
    padding: 16px 0;
    text-align: center;
  }

  .bp-trigger-btn {
    min-height: 22px;
    padding: 0 8px;
    font-size: 10.5px;
  }

</style>
