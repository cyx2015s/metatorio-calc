<script lang="ts">
  import { isEnergyFlow } from "../../dual-var";
  import { resourceOf } from "../../flow-key";
  import { mechanicPlace, mechanicPrimary } from "../../mechanics/presentation";
  import { runtime } from "../../runtime/store.svelte";
  import type {
    ActivityBound_Serialize as Bound, ActivityConstraint_Serialize as Row,
  } from "../../runtime/activity-bindings";
  import type {
    ExchangePort_Serialize as Port, FactoryExchangeOutput_Serialize as Output,
  } from "../../runtime/bindings";
  import { budgetText, fmt, qualityName, resourceLabel } from "./analysis";

  let { ports, output, rows, rowUnits, bound }: {
    ports: Port[];
    output?: Output;
    rows: Row[];
    rowUnits: ReadonlyMap<string, string>;
    bound: (b: Bound) => string;
  } = $props();

  const name = (kind: string, id: string) => runtime.localizedName(kind, id);
  const factory = $derived(runtime.selectedScope);
  const machines = $derived(new Map(factory?.mechanics.map(m => [m.id, m])));
  const report = $derived(output?.report);
  function mechanicLabel(id: number) {
    const entry = machines.get(id);
    if (!entry) return "#" + id;
    const m = entry.mechanic;
    const address = mechanicPlace(m, entry.location ?? factory?.default_location, name, runtime.processes);
    const r = mechanicPrimary(m, runtime.processes);
    return ["#" + id, address, r.name && qualityName(r.prototypeKind, { id: r.name, quality: r.quality }, name),
      r.mode || (m.machine && qualityName("machine", m.machine, name))].filter(Boolean).join(" · ");
  }

  function portLabel(port: Port) {
    const {flow} = port;
    const label = resourceLabel(resourceOf(port, factory?.default_location), name);
    // Keep prototype IDs visible, even when localized names collide.
    if (typeof flow !== "string" && flow.Item) {
      const { id, quality } = flow.Item;
      return (label === id ? "" : label + " · ") + id + " @" + quality;
    }
    return label;
  }

  type View = {
    label: string;
    count: number;
    columns: string[];
    note?: string;
    cells: (i: number) => (string | number | null)[];
  };
  const views = $derived.by(() => {
    const all: View[] = [{
      label: "交换端口", count: ports.length,
      columns: ["模型行", "方向", "工厂资源", "行单位", ...(report ? ["交换量"] : [])],
      cells(i) {
        const port = report?.ports[i].port ?? ports[i];
        const {row, direction} = port;
        return [row, direction === "from-factory" ? "工厂 → 模型" : "模型 → 工厂",
          portLabel(port), rowUnits.get(row) ?? "未声明", ...(report ? [report.ports[i].amount] : [])];
      },
    }];
    if (!output) return all;
    const { report: r, row_units, activity_units } = output;
    all.push({
      label: "外部活动", count: r.activities.length,
      columns: ["活动", "活动量", "单位", "单位成本"],
      cells(i) {
        const a = r.activities[i];
        return [a.id, a.amount, activity_units[i], a.unit_cost];
      },
    }, {
      label: "工厂机制", count: r.mechanics.length,
      columns: ["已用机制", "运行系数", "单位成本"],
      note: "运行系数沿用原工厂机制的单位，生产设备按等效台数计。",
      cells(i) {
        const m = r.mechanics[i];
        return [mechanicLabel(m.id), m.amount, m.unit_cost];
      },
    }, {
      label: "工厂采购", count: r.supplies.length,
      columns: ["资源", "外供量", "单位", "折算单价", "采购成本"],
      cells(i) {
        const { resource, amount, cost } = r.supplies[i];
        return [resourceLabel(resource, name), amount, isEnergyFlow(resource.flow) ? "W" : "/s",
          cost != null && amount ? fmt(cost / amount) : null, cost];
      },
    }, {
      label: "工厂预算", count: r.limits.length,
      columns: ["预算", "实际值", "超限量", "超限费用", "触及边界"],
      note: "设备数只计工厂设备。用电与净流量包含端口交换，外部模型内部的消耗由模型自行约束。",
      cells(i) {
        const b = factory?.budgets?.[i];
        const u = r.limits[i];
        return [b ? budgetText(b, name, factory?.default_location) : "#" + (i + 1), u.value, u.excess, u.charge, u.tight ? "是" : "否"];
      },
    }, {
      label: "模型约束", count: r.rows.length,
      columns: ["约束行", "单位", "界限", "实际值", "残差", "违例"],
      note: "端口行包含交换量。残差为实际值减去界限，只有越界部分计入违例。",
      cells(i) {
        const row = r.rows[i];
        return [row.id, row_units[i], bound(rows[i].bound), row.total, row.residual, row.violation];
      },
    });
    return all;
  });

  // Keep all rows available without rendering the entire model.
  const pageSize = 16;
  let tab = $state(0);
  let page = $state(1);
  const current = $derived(views[tab]);
  const pages = $derived(Math.ceil(current.count / pageSize));
  const visible = $derived.by(() => {
    const start = (page - 1) * pageSize;
    return Array.from({ length: Math.min(pageSize, current.count - start) }, (_, i) => current.cells(start + i));
  });
</script>

<section aria-label={output ? "联合试算结果" : "端口对应关系"}>
  {#if report && output}
    <div class="summary" role="status">
      <strong><label>联合最小成本 <output>{report.cost ?? "—"}</output></label> <span>{output.model.cost_unit}</span></strong>
      {#if output.model.fidelity === "approximate"}<span class="warn">近似模型</span>{/if}
      <span>{report.solver} · {report.variables} 个变量 · {report.constraints} 条约束</span>
      <span>{report.strict_sink ? "严格消耗" : "允许余量"}</span>
      <span>模型最大违例 {report.max_violation ?? "—"}</span>
    </div>
    <nav aria-label="联合试算明细">
      {#each views as v, i}
        <button aria-pressed={i === tab} onclick={() => { tab = i; page = 1; }}>{v.label} · {v.count}</button>
      {/each}
    </nav>
  {/if}
  {#if current.note}<p>{current.note}</p>{/if}
  {#if pages > 1}
    <div class="pages">
      <button class="btn" disabled={page === 1} onclick={() => page--}>上一页</button>
      <span>{page} / {pages} 页</span>
      <button class="btn" disabled={page === pages} onclick={() => page++}>下一页</button>
    </div>
  {/if}
  {#if current.count}
    <table>
      <thead><tr>{#each current.columns as label}<th scope="col">{label}</th>{/each}</tr></thead>
      <tbody>
        {#each visible as row}
          <tr>
            <th scope="row">{row[0]}</th>
            {#each row.slice(1) as cell, i}
              <td data-label={current.columns[i + 1]}>{cell ?? "—"}</td>
            {/each}
          </tr>
        {/each}
      </tbody>
    </table>
  {:else}
    <p>没有{current.label}记录。</p>
  {/if}
</section>

<style>
  .summary, .pages, nav { display: flex; flex-wrap: wrap; align-items: center; gap: 6px 12px; }
  .summary { padding: 10px; background: var(--accent-dim); border-radius: 5px; }
  .summary strong { color: var(--accent); font-size: 15px; }
  .warn { color: var(--warn); }
  p, .pages { font-size: 12px; color: var(--muted); margin: 6px 0; }
  .pages { justify-content: flex-end; }
  nav button { cursor: pointer; border: none; border-bottom: 2px solid transparent;
    padding: 8px 0; color: var(--muted); background: transparent; }
  nav button[aria-pressed="true"] { border-color: var(--accent); color: var(--accent); }
  table { width: 100%; table-layout: fixed; border-collapse: collapse; font-size: 12px; }
  th, td { padding: 6px; text-align: right; vertical-align: top; }
  th { font-weight: 500; }
  th:first-child { text-align: left; width: 22%; }
  thead { color: var(--muted); background: var(--panel-elev); }
  tbody { font: 12px/1.6 var(--mono); }
  tbody tr { border-bottom: 1px solid var(--line); }
  @media (max-width: 670px) {
    table, tbody, tr { display: block; }
    thead { display: none; }
    tbody th:first-child { display: block; width: auto; color: var(--accent); }
    td { display: grid; grid-template-columns: 80px minmax(0, 1fr); padding: 2px 6px; }
    td::before { content: attr(data-label); text-align: left; color: var(--muted); font-family: var(--sans); }
  }
</style>
