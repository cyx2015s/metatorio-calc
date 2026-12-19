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
  import type { ActiveClusterZone } from "$lib/cluster";
  import { diagnosticFrom } from "$lib/diagnostic";
  import { isEnergyFlow } from "$lib/dual-var";
  import { locationKey } from "$lib/mechanics/located";
  import { networkFlowKey, networkRate } from "$lib/mechanics/network";
  import type { MechanicViewMode } from "$lib/mechanics/workspace";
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
  import BlueprintModal from "./BlueprintModal.svelte";
  import BuildingSummary, {
    aggregateBomBucket,
    groupEntriesByLocation,
    unwrapBomEntries,
    type BomRawEntry,
  } from "./BuildingSummary.svelte";
  import DiagnosticView from "./DiagnosticView.svelte";
  import FactoryClusterSummary from "./FactoryClusterSummary.svelte";
  import FlowRef from "./FlowRef.svelte";
  import LocationIcon from "./LocationIcon.svelte";

  type TraceMode = "producers" | "consumers" | "network" | "suggest";

  interface SolveFlowRow {
    key: string;
    flowKey: string;
    flow: DualVar;
    location?: Location;
    amount: number;
  }

  let {
    solve,
    universeSolve = null,
    error = null,
    diagnostic = null,
    busy = false,
    phase,
    targets,
    onStartTarget,
    onPlan,
    onSuggest,
    mechanics,
    solutions,
    activeTab = $bindable<"flows" | "bom" | "clusters">("flows"),
    bpOpen = $bindable(false),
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
    solve: SolveResult | null;
    universeSolve?: UniverseSolveResult | null;
    error?: string | null;
    diagnostic?: RuntimeDiagnostic | null;
    busy?: boolean;
    phase: SolvePhase;
    targets: FlowTarget[];
    onStartTarget?: () => void;
    onPlan?: () => void;
    onSuggest?: (flow: DualVar, location?: Location) => void;
    mechanics?: readonly BomRawEntry[];
    solutions?: ReadonlyMap<number, { amount: number; cost: number }>;
    activeTab?: "flows" | "bom" | "clusters";
    bpOpen?: boolean;
    activeClusterZone?: ActiveClusterZone | null;
    currentView?: MechanicViewMode;
    onSelectClusterZone?: (zone: ActiveClusterZone | null) => void;
    onRevealMechanic?: (mechanicId: number) => void;
    onRevealInList?: (mechanicId: number) => void;
    onRevealInNetwork?: (mechanicId: number) => void;
    onTraceFlow?: (flow: DualVar, mode: TraceMode, location?: Location) => void;
    onAddExternalInput?: (flow: DualVar, location?: Location) => void;
    onAddTarget?: (flow: DualVar, location?: Location) => void;
    onDisableStrictSink?: () => void;
  } = $props();

  let showResiduals = $state(false);
  let clusterZoneCount = $state<number | null>(null);
  let groupOpen = $state({
    inputs: true,
    outputs: true,
    utilities: false,
  });

  const status = $derived(solve && "solved" in solve.status ? solve.status.solved : null);
  const located = $derived(
    universeSolve?.status.status === "solved" ? universeSolve.status : null,
  );
  const failed = $derived(
    universeSolve?.status.status === "not-solved" ? universeSolve.status : null,
  );
  const ordinaryFailure = $derived(
    solve && "not-solved" in solve.status ? solve.status["not-solved"] : null,
  );
  const solved = $derived(!!status || !!located);
  const failure = $derived(failed ?? ordinaryFailure);
  const planning = $derived(phase === "planning");
  const errorDetail = $derived(error ? diagnostic ??
    (runtime.solveDiagnostic?.message === error ? runtime.solveDiagnostic : diagnosticFrom(error)) : null);
  const cost = $derived(located?.cost ?? status?.cost ?? 0);
  const timeScale = $derived(runtime.selectedProject?.settings.time_scale ?? "seconds");
  const solveKey = $derived(
    `${runtime.selectedProjectId ?? ""}:${runtime.selectedFactoryId ?? ""}:${cost.toFixed(6)}:${status?.mechanics.length ?? 0}`,
  );

  const effectiveSolutions = $derived.by(() => {
    if (solutions) return solutions;
    const list = located?.mechanics ?? status?.mechanics ?? [];
    return new Map(
      list.map((m) => [m.mechanic, { amount: m.amount ?? NaN, cost: m.cost ?? NaN }] as const),
    );
  });

  const canShowBom = $derived(!!(mechanics && mechanics.length > 0));
  const canShowClusters = $derived(!!(status && !located && runtime.selectedProjectId != null && runtime.selectedFactoryId != null));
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
  });

  const buildings = $derived.by(() => {
    if (!mechanics?.length) return { count: 0, total: 0 };
    const entries = unwrapBomEntries(mechanics, effectiveSolutions);
    const rows = aggregateBomBucket(entries).buildings;
    // 同种设备可以在同一地点合并后取整，不能用另一星球的剩余产能抵扣。
    const groups = located ? groupEntriesByLocation(entries) : [];
    const perSite = groups.length > 1
      ? groups.flatMap((group) => aggregateBomBucket(group.entries).buildings)
      : rows;
    return {
      count: rows.length || entries.length,
      total: perSite.reduce((sum, row) => sum + row.ceil, 0),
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
    const source = located
      ? located.flows.map((f) => ({
          flow: f.flow.flow,
          location: f.flow.location as Location | undefined,
          amount: f.amount ?? NaN,
        }))
      : (status?.flows ?? []).map((f) => ({
          flow: f.flow,
          location: undefined as Location | undefined,
          amount: f.amount ?? NaN,
        }));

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
      } else if (row.flow === "Heat") {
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
        label: "净外部输入（消耗/缺口）",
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

  const diagnosticFlowClick = $derived(
    onSuggest ??
      (onTraceFlow
        ? (flow: DualVar, location?: Location) => onTraceFlow(flow, "suggest", location)
        : undefined),
  );

  function triggerPrimaryFlow(flow: DualVar, location?: Location) {
    if (onSuggest) onSuggest(flow, location);
    else onTraceFlow?.(flow, "suggest", location);
  }
</script>

{#snippet flowRow(row: SolveFlowRow, residual = false)}
  <div class="row-item one-line result-row" class:residual-row={residual}>
    {#if row.location}<LocationIcon location={row.location} size={20} />{/if}
    <FlowRef
      flow={row.flow}
      grow
      showQualifiers={false}
      size={20}
      flowRate={row.amount}
      rateBasis="solution"
      hint={onSuggest || onTraceFlow ? "左键/右键查看供给与消耗建议" : undefined}
      onClick={onSuggest || onTraceFlow ? () => triggerPrimaryFlow(row.flow, row.location) : undefined}
      onContextMenu={onSuggest || onTraceFlow ? () => triggerPrimaryFlow(row.flow, row.location) : undefined}
    />
    <strong
      class="mono amount"
      class:amount-pos={!residual && row.amount > 0}
      class:amount-neg={!residual && row.amount < 0}
    >
      {row.amount < 0 ? "-" : row.amount > 0 ? "+" : ""}{networkRate(row.flow, row.amount, timeScale)}
    </strong>
    {#if onTraceFlow}
      <span class="trace-actions">
        <button
          type="button"
          class="micro-btn"
          title="筛选产出此流的机制"
          aria-label="筛选产出机制"
          onclick={() => onTraceFlow(row.flow, "producers", row.location)}
        >查产出</button>
        <button
          type="button"
          class="micro-btn"
          title="筛选消耗此流的机制"
          aria-label="筛选消耗机制"
          onclick={() => onTraceFlow(row.flow, "consumers", row.location)}
        >查消耗</button>
        <button
          type="button"
          class="micro-btn"
          title="在生产网络中定位"
          aria-label="在网络中定位"
          onclick={() => onTraceFlow(row.flow, "network", row.location)}
        >网络定位</button>
        <button
          type="button"
          class="micro-btn"
          title="查看供给与消耗建议"
          aria-label="查看建议"
          onclick={() => onTraceFlow(row.flow, "suggest", row.location)}
        >建议</button>
      </span>
    {:else if onSuggest}
      <span class="trace-actions">
        <button
          type="button"
          class="micro-btn"
          title="查看供给与消耗建议"
          aria-label="查看建议"
          onclick={() => onSuggest(row.flow, row.location)}
        >建议</button>
      </span>
    {/if}
  </div>
{/snippet}

<section class="panel solve-panel">
  <div class="solve-head">
    <div class="title">生产结果</div>
    <span class="chip" role="status" class:ok={phase === "solved"} class:warn={phase === "failed"}>
      {phaseLabels[phase]}
    </span>
  </div>

  {#if errorDetail}
    <div class="err-box" role="alert">
      <strong>{errorDetail.code.startsWith("auto-plan") ? "自动规划失败" : "求解失败"}</strong>
      <DiagnosticView
        diagnostic={errorDetail}
        onFlowClick={diagnosticFlowClick}
        {onAddExternalInput}
        {onAddTarget}
        {onDisableStrictSink}
      />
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
        <p>自动规划会按目标挑选配方和机器。也可以用「添加机制」手动搭建生产线。</p>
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
                located_no_provider: failed?.no_provider ?? [], flows: [],
              }}
              onFlowClick={diagnosticFlowClick}
              {onAddExternalInput}
            />
          </details>
        {/if}
      {/if}
    </div>
  {:else if solved}
    <div class="cost-block">
      <div class="cost-head">
        <strong class="summary-title">{error || busy || planning ? "上次求解" : "生产概览"}</strong>
        {#if status && !located}
          <button
            type="button"
            class="btn bp-trigger-btn"
            disabled={busy}
            title="为当前已求解工厂配置并生成 Factorio 2.1 蓝图"
            onclick={() => (bpOpen = true)}
          >
            生成蓝图…
          </button>
        {/if}
      </div>
      <div class="metrics">
        <div title="按地点、设备与品质合并后向上取整，不含插件塔和推荐蓄电器">
          <span>预计设备</span>
          <strong>{buildings.total.toLocaleString()} 台</strong>
        </div>
        <div>
          <span>{netPower > 0 ? "净供电" : "净用电"}</span>
          <strong>{networkRate("Electricity", netPower, timeScale)}</strong>
        </div>
      </div>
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
      <div class="cost-note" title="机制与外部输入成本之和">
        总成本 <span class="mono cost-value">{cost.toFixed(3)}</span>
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
          isUniverse={!!located}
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
              : "所有流已完全配平（无净流入或盈余）。"}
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
  {:else if !error && failed}
    <div class="err-box">
      <strong>未求解</strong>
      <DiagnosticView
        diagnostic={{
          code: "not-solved",
          message: failed.description,
          no_provider: [],
          no_consumer: [],
          located_no_provider: failed.no_provider,
          located_no_consumer: failed.no_consumer,
          flows: [],
        }}
        onFlowClick={diagnosticFlowClick}
        {onAddExternalInput}
        {onAddTarget}
        {onDisableStrictSink}
      />
    </div>
  {:else if !error && ordinaryFailure}
    <div class="err-box">
      <strong>未求解</strong>
      <DiagnosticView
        diagnostic={{
          code: "not-solved",
          message: ordinaryFailure.description,
          no_provider: ordinaryFailure.no_provider,
          no_consumer: ordinaryFailure.no_consumer,
          flows: [],
        }}
        onFlowClick={diagnosticFlowClick}
        {onAddExternalInput}
        {onAddTarget}
        {onDisableStrictSink}
      />
    </div>
  {:else if !error}
    <div class="empty-hint">改动后会用现有机制重新求解。需要重新选择配方时，请点「自动规划」。</div>
  {/if}
</section>


<BlueprintModal
  bind:open={bpOpen}
  projectId={runtime.selectedProjectId}
  factoryId={runtime.selectedFactoryId}
  factoryName={runtime.selectedFactory?.name ?? ""}
  {timeScale}
  {solveKey}
/>

<style>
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
    padding-bottom: 10px;
    border-bottom: 1px solid var(--line);
  }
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
    flex-wrap: wrap;
    padding: 6px 4px;
    row-gap: 4px;
    border-radius: var(--radius-sm);
    transition: background-color var(--transition-fast, 120ms cubic-bezier(0.22, 1, 0.36, 1));
  }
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
  .trace-actions {
    display: inline-flex;
    align-items: center;
    gap: 4px;
    flex: 0 0 auto;
  }
  @container (max-width: 405px) {
    .trace-actions { flex: 1 0 100%; }
    .micro-btn { flex: 1 0 auto; }
  }
  .micro-btn {
    min-height: 26px;
    padding: 0 4px;
    color: var(--muted);
    background: transparent;
    border: 1px solid var(--line);
    border-radius: 3px;
    font-size: 11px;
    line-height: 1.2;
    white-space: nowrap;
    cursor: pointer;
    transition: color var(--transition-fast, 120ms cubic-bezier(0.22, 1, 0.36, 1)),
      background-color var(--transition-fast, 120ms cubic-bezier(0.22, 1, 0.36, 1)),
      border-color var(--transition-fast, 120ms cubic-bezier(0.22, 1, 0.36, 1));
  }
  .micro-btn:hover {
    color: var(--text);
    background: var(--panel-elev);
    border-color: var(--line-strong);
  }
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
