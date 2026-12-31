<script lang="ts">
  import type { Localize } from "../../display-labels";
  import { runtime } from "../../runtime/store.svelte";
  import { isEnergyFlow } from "../../dual-var";
  import type {
    Budget_Serialize as Budget, FrontierReport_Serialize as Report,
    Indicator_Serialize as Indicator, Resource_Serialize as Resource,
  } from "../../runtime/bindings";
  import { budgetText, chartAxis, differences, fmt, markerOffsets, metricLabel, resourceLabel, signed, usageLabel } from "./analysis";

  let { result, x, y, budgets, name, candidates, preserve, saving, reading, apply }: {
    result: Report; x: Indicator; y: Indicator; budgets: Budget[]; name: Localize;
    candidates: boolean; preserve: boolean; saving: boolean; reading: boolean; apply: (index: number) => void;
  } = $props();

  let selected = $state(0);
  let compare = $state(1);
  let confirm = $state(false);
  let view = $state<"machines" | "supplies" | "binding">("machines");
  let onlyChanges = $state(true);
  let filter = $state("");
  const points = $derived(result.points);
  // Only draw a segment with a reported exchange rate. A pair of
  // individually feasible points can require opposite fuel directions.
  const connected = $derived(points.every((p, i) => !i || p.exchange != null));
  const point = $derived(points[selected]);
  const other = $derived(points[compare]);
  const ax = $derived(chartAxis(points.map(p => p.x!)));
  const ay = $derived(chartAxis(points.map(p => p.y!)));
  const xLabel = $derived(metricLabel(x, name, runtime.defaultLocation));
  const yLabel = $derived(metricLabel(y, name, runtime.defaultLocation));
  let width = $state(400);
  let height = $state(156);
  const positions = $derived(points.map(p => ({ x: ax.position(p.x!), y: ay.position(p.y!) })));
  const offsets = $derived(markerOffsets(positions, width, height));
  const path = $derived(points.map(p => `${ax.position(p.x!)},${100-ay.position(p.y!)}`).join(" "));
  const supplyKey = (r: Resource) => JSON.stringify(r);
  const usage = $derived(differences(other?.mechanics ?? [], point.mechanics, m => m.id, m => m.amount));
  const supplies = $derived(differences(other?.supplies ?? [], point.supplies, s => supplyKey(s.resource), s => s.amount));
  const binding = $derived(differences(other?.binding ?? [], point.binding, supplyKey, () => 1));
  const rows = $derived.by(() => {
    if (view === "machines") return usage.map(row => ({
      ...row, label: usageLabel(row.entry, name, runtime.processes), hint: `#${row.entry.id}`, unit: "",
    }));
    if (view === "supplies") return supplies.map(row => ({
      ...row, label: resourceLabel(row.entry.resource, name), hint: "", unit: isEnergyFlow(row.entry.resource.flow) ? "W" : "/s",
    }));
    return binding.map(row => ({ ...row, label: resourceLabel(row.entry, name), hint: "", unit: "" }));
  });
  const filtered = $derived(rows.filter(r =>
    (!onlyChanges || !other || Math.abs(r.delta) > Math.max(1, Math.abs(r.from), Math.abs(r.to)) * 1e-8)
    && (!filter || (r.label + r.hint).toLowerCase().includes(filter.trim().toLowerCase()))));

  function select(i: number) {
    if (saving || i === selected) return;
    compare = selected;
    selected = i;
    confirm = false;
  }
</script>

<div class="status" class:warn={result.pending > 0 || !connected}>
  <strong>{result.pending ? `近似前沿 · 剩余求解次数不足，${result.pending} 个区间未验证`
    : !connected ? `找到 ${points.length} 个可行点，不保证点间可行`
    : points.length === 1 ? "两个指标在容差内同优" : `已验证 ${points.length} 个折点`}</strong>
  <span>求解 {result.solves} / {result.budget} 次 · 容差 {result.tolerance}</span>
</div>
<section class="overview">
  <div class="chart">
    <div class="axis">↓ {yLabel}</div>
    <div class="plot" bind:clientWidth={width} bind:clientHeight={height}>
      {#each ay.ticks as tick}
        <div class="grid-y" style:bottom={ay.position(tick)+"%"}><span>{fmt(tick)}</span></div>
      {/each}
      {#each ax.ticks as tick}
        <div class="grid-x" style:left={ax.position(tick)+"%"}><span>{fmt(tick)}</span></div>
      {/each}
      <svg viewBox="0 0 100 100" preserveAspectRatio="none" aria-hidden="true">
        {#if connected}
          <polyline points={path} class:approx={!!result.pending} vector-effect="non-scaling-stroke" />
        {/if}
      </svg>
      {#each points as p, i}
        {@const pos = positions[i]}
        {@const off = offsets[i]}
        {#if off.dy}
          <div class="anchor" style:left={pos.x+"%"} style:bottom={pos.y+"%"}>
            <i style:width={Math.hypot(off.dx, off.dy)+"px"} style:transform={"rotate("+Math.atan2(off.dy, off.dx)+"rad)"}></i>
          </div>
        {/if}
        <button class="dot" class:offset={!!off.dy} class:picked={i === selected} aria-pressed={i === selected} disabled={saving}
          aria-label={`折点 ${i+1}，${xLabel} ${fmt(p.x)}，${yLabel} ${fmt(p.y)}`}
          title={`#${i+1} · ${fmt(p.x)}，${fmt(p.y)}`}
          style:left={"calc(" + pos.x + "% + " + off.dx + "px)"}
          style:bottom={"calc(" + pos.y + "% - " + off.dy + "px)"} onclick={() => select(i)}>
          {off.dy ? i+1 : ""}
        </button>
      {/each}
    </div>
    <div class="axis right">← {xLabel}</div>
  </div>
  <div class="points">
    <div class="columns headings">
      <span>#</span><span>{xLabel}</span><span>{yLabel}</span>
      <span title="相邻折点之间 −Δ纵轴 / Δ横轴">边际交换量</span>
    </div>
    {#each points as p, i}
      <button class="columns" aria-pressed={i === selected} disabled={saving} onclick={() => select(i)}>
        <span>{i+1}</span><span title={String(p.x)}>{fmt(p.x)}</span><span title={String(p.y)}>{fmt(p.y)}</span><span>{fmt(p.exchange)}</span>
      </button>
    {/each}
    <p>从上一点向右移动，横轴每增加 1 单位，纵轴减少的量。连线只表示连续权衡。</p>
  </div>
</section>

<div class="selection">
  <strong>折点 {selected+1}</strong>
  <span>总成本 {fmt(point.cost)}</span>
  {#if other}
    <label>对比
      <select aria-label="对比折点" bind:value={compare}>
        {#each points as _, i}
          {#if selected !== i}<option value={i}>折点 {i+1}</option>{/if}
        {/each}
      </select>
    </label>
    <span class="change">横轴 {signed(point.x! - other.x!)} · 纵轴 {signed(point.y! - other.y!)}</span>
  {/if}
  <button class="btn primary" disabled={saving || reading} onclick={() => confirm = !confirm}>{confirm ? "返回比较" : "应用此折点…"}</button>
</div>
{#if confirm}
  <div class="confirm">
    <div>
      保存预览预算，按折点限制{[x !== "cost" ? xLabel : "", y !== "cost" ? yLabel : ""].filter(Boolean).join("、")}并重算。
      {!candidates ? "保留当前机制列表。" : preserve
        ? "保留已有机制，跳过原地点已停用的配置，追加缺少的机制并启用严格供给。"
        : "将用本点的非零机制替换当前机制列表并启用严格供给。"}
      可一次撤销。连续台数供规划参考。
    </div>
    <button class="btn primary" disabled={saving || reading} onclick={() => apply(selected)}>{saving ? "正在应用…" : "确认应用并重算"}</button>
  </div>
{/if}
{#each point.limits as limit, i}
  <div class="limit" class:warn={limit.excess! > 0}>
    {budgetText(budgets[i], name, runtime.defaultLocation)} · 实际 {fmt(limit.value)}
    {#if other}（对比 {fmt(other.limits[i].value)}）{/if}
    {limit.tight ? " · 紧约束" : ""}
    {#if limit.excess! > 0} · 超限 {fmt(limit.excess)} · 罚值 {fmt(limit.charge)}{/if}
  </div>
{/each}

{#if point.inspections?.length}
  <section class="inspections" aria-label={"折点 " + (selected + 1) + " 的扩展检查"}>
    {#each point.inspections as inspection}
      <article>
        <h4>{inspection.title} <small>{inspection.id}</small></h4>
        {#if inspection.facts.length}
          <dl>
            {#each inspection.facts as fact}
              <div>
                <dt>{fact.label}</dt>
                <dd title={String(fact.value)}>{fmt(fact.value)} {fact.unit}</dd>
              </div>
            {/each}
          </dl>
        {/if}
        {#each inspection.notes as note}<p>{note}</p>{/each}
      </article>
    {/each}
  </section>
{/if}

<div class="tools">
  <div class="tabs">
    <button aria-pressed={view === "machines"} onclick={() => view = "machines"}>机制与配方 {point.mechanics.length}</button>
    <button aria-pressed={view === "supplies"} onclick={() => view = "supplies"}>外供 {point.supplies.length}</button>
    <button aria-pressed={view === "binding"} onclick={() => view = "binding"}>紧平衡 {point.binding.length}</button>
  </div>
  {#if other}
    <label><input type="checkbox" bind:checked={onlyChanges} /> 仅看变化</label>
  {/if}
  <input type="search" placeholder="筛选名称" aria-label="筛选折点明细" bind:value={filter} />
</div>
<div class="list">
  <div class="line headings">
    <span>{view === "machines" ? "连续活动量 · 生产设备按等效台数" : view === "supplies" ? "外部供给量" : "有活动的紧平衡流"}</span>
    {#if other}<span>折点 {compare+1}</span>{/if}<span>折点 {selected+1}</span>{#if other}<span>变化</span>{/if}
  </div>
  {#each filtered as r}
    <div class="line">
      <span title={r.label}>{r.label} <small>{r.hint} {r.unit}</small></span>
      {#if other}<span>{view === "binding" ? (r.from ? "紧" : "—") : fmt(r.from)}</span>{/if}
      <span>{view === "binding" ? (r.to ? "紧" : "—") : fmt(r.to)}</span>
      {#if other}
        <span class:increased={r.delta > 0} class:decreased={r.delta < 0}>
          {view === "binding" ? (r.delta > 0 ? "新增" : r.delta < 0 ? "解除" : "不变") : signed(r.delta)}
        </span>
      {/if}
    </div>
  {:else}
    <p>没有符合条件的条目。</p>
  {/each}
</div>

<style>
  .status, .selection, .tools, .tabs, .confirm, label {
    display: flex; align-items: center; gap: 10px; flex-wrap: wrap;
  }
  .status { justify-content: space-between; }
  .status strong { color: var(--ok); }
  .status span, p, .limit, small, .change { color: var(--muted); font-size: 12px; }
  .warn, .warn strong { color: var(--warn); }
  .overview { display: grid; grid-template-columns: 1fr 1fr; gap: 12px; margin-top: 10px; }
  .chart, .points, .list { min-width: 0; border: 1px solid var(--line); border-radius: 7px; }
  .chart { background: var(--bg); padding: 12px; }
  .axis { font-size: 12px; color: var(--muted); overflow-wrap: anywhere; }
  .right { text-align: right; }
  .plot { position: relative; height: 156px; margin: 18px 35px 34px 74px; }
  .grid-x, .grid-y { position: absolute; color: var(--muted); font: 11px var(--mono); }
  .grid-y { width: 100%; border-bottom: 1px solid var(--line); }
  .grid-x { height: 100%; border-left: 1px solid var(--line); }
  .grid-x span { position: absolute; top: calc(100% + 10px); transform: translateX(-50%); }
  .grid-y span { position: absolute; right: calc(100% + 12px); transform: translateY(-50%); }
  .plot svg { position: absolute; width: 100%; height: 100%; }
  polyline { stroke: var(--accent); stroke-width: 2px; fill: none; }
  .approx { stroke-dasharray: 5 4; }
  .dot {
    position: absolute; background: var(--panel); border: 2px solid var(--accent); border-radius: 50%;
    height: 12px; width: 12px; padding: 0; transform: translate(-50%, 50%);
  }
  .anchor { position: absolute; pointer-events: none; }
  .anchor::before { content: ""; position: absolute; width: 6px; height: 6px; background: var(--accent); border-radius: 50%; transform: translate(-50%,-50%); }
  .anchor i { display: block; height: 1px; position: absolute; transform-origin: left; background: var(--accent-line); }
  .dot.offset { height: 22px; width: 22px; color: var(--accent); font: 11px var(--mono); }
  .dot.offset:is(.picked, :hover, :focus-visible) { color: var(--accent-ink); }
  .dot:hover, .dot:focus-visible, .picked { z-index: 1; background: var(--accent); box-shadow: 0 0 0 4px var(--accent-dim); }
  .points { max-height: 268px; overflow: auto; }
  .columns { width: 100%; display: grid; grid-template-columns: 26px repeat(3, minmax(0,1fr)); gap: 6px; }
  .columns, .line { border: 0; border-bottom: 1px solid var(--line); background: transparent; font: 12px var(--mono); text-align: right; padding: 9px; }
  .columns span { overflow-wrap: anywhere; }
  .columns span:first-child, .line span:first-child { text-align: left; }
  .columns:hover, .line:not(.headings):hover, .tabs button:hover { background: var(--card-hover); }
  .selection { margin: 14px 0; }
  .selection button { margin-left: auto; }
  .limit { margin: 6px 0; }
  .inspections { display: grid; gap: 8px; margin: 12px 0; font-size: 12px; overflow-wrap: anywhere; }
  .inspections article { min-width: 0; padding: 10px 12px; border-radius: 6px; background: var(--panel-elev); }
  .inspections h4 { margin: 0; font-size: 13px; }
  .inspections small { margin-left: 6px; font-weight: normal; }
  .inspections dl { display: flex; flex-wrap: wrap; gap: 6px 20px; margin: 8px 0 0; }
  .inspections dl div { display: flex; flex-wrap: wrap; gap: 3px 8px; min-width: 0; }
  .inspections dt { color: var(--muted); }
  .inspections dd { margin: 0; font-family: var(--mono); }
  .inspections p { padding: 5px 0 0; white-space: pre-wrap; }
  .confirm { background: var(--accent-dim); padding: 10px; border-radius: 6px; line-height: 1.7; margin-bottom: 10px; }
  .confirm div { flex: 1 1 300px; }
  .tools { gap: 8px; margin: 10px 0; }
  .tools, .confirm { font-size: 12px; }
  .tabs { margin-right: auto; gap: 4px; }
  .tabs button { border: 0; background: transparent; color: var(--muted); border-radius: 5px; padding: 7px; }
  button[aria-pressed=true]:not(.dot) { background: var(--accent-dim); color: var(--accent); }
  input[type="checkbox"] { height: auto !important; margin: 0; }
  input[type="search"] { width: 150px; }
  .list { overflow: auto; max-height: 365px; }
  .line { display: flex; min-width: 440px; align-items: center; }
  .line span { flex: 0 0 21%; }
  .line span:first-child { flex: 1; min-width: 0; overflow: hidden; text-overflow: ellipsis; white-space: nowrap; }
  .headings { color: var(--muted); background: var(--panel-elev); position: sticky; top: 0; z-index: 1; font-family: inherit; }
  .increased { color: var(--warn); }
  .decreased { color: var(--ok); }
  p { padding: 10px; margin: 0; line-height: 1.6; }
  @media (max-width: 900px) { .overview { grid-template-columns: 100%; } }
  @media (max-width: 500px) {
    .grid-x:nth-of-type(even) span { display: none; }
    .columns { grid-template-columns: 17px repeat(3, minmax(0,1fr)); font-size: 11px; }
  }
</style>
