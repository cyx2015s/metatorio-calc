<script lang="ts">
  import { compactNumber } from "$lib/format";
  import { presentFlow } from "$lib/dual-var";
  import { networkRate } from "$lib/mechanics/network";
  import { mechanicKindLabels } from "$lib/mechanics/presentation";
  import { runtime } from "$lib/runtime/store.svelte";
  import type { BlueprintExportResult, BlueprintPortFlow, BlueprintResourceRef, DualVar, TimeScale } from "$lib/runtime/types";
  import ResourceTransfers from "./ResourceTransfers.svelte";
  import BlueprintMap from "./BlueprintMap.svelte";
  import { assignedCapacity, cardinal, percent, receiverCenter, type Connection, type MapFocus } from "./blueprint-map";
  import Icon from "./Icon.svelte";

  let { data, timeScale }: { data: BlueprintExportResult; timeScale: TimeScale } = $props();
  let section = $state<"map" | "report">("map");
  let focused = $state.raw<MapFocus | null>(null);
  let query = $state("");
  const box = $derived(data.production_bounds);
  const options = $derived(data.effective_options);
  const ports = $derived(data.ports);
  const verification = $derived(data.verification);
  const independent = $derived(data.installations.length > 0);
  const cut = $derived(data.boundary);
  const inbound = $derived(data.connections.filter(p => !p.output).length);
  const intake = $derived(options.input_side && options.input_side !== "any"
    ? data.connections.find(p => !p.output)?.side : null);
  const bins = $derived(data.output_chests ?? []);
  const belts = $derived(data.connections.filter(p => p.output && p.flow.resource.kind === "item"));
  const outlet = $derived(options.output_side && options.output_side !== "any" ? belts[0]?.side : null);
  const group = (entry: Connection) => "side" in entry ? Number(entry.output) : 2;
  const unit = $derived(timeScale === "hours" ? "h" : timeScale === "minutes" ? "min" : "s");
  const factor = $derived(unit === "h" ? 3600 : unit === "min" ? 60 : 1);
  const rows = $derived.by(() => {
    const q = query.trim().toLowerCase();
    return [...data.connections, ...bins].filter(({ flow }) =>
      !q || resourceName(flow.resource).toLowerCase().includes(q) || flow.resource.name.toLowerCase().includes(q),
    ).sort((a, b) => group(a) - group(b) || a.y - b.y || a.x - b.x);
  });

  function resourceName(resource: BlueprintResourceRef) {
    const label = runtime.localizedName(resource.kind === "fluid" ? "fluid" : "item", resource.name);
    return resource.quality && resource.quality !== "normal"
      ? label + " · " + runtime.localizedName("quality", resource.quality) : label;
  }
  function rate(flow: BlueprintPortFlow) {
    if (flow.rate === 0) return "按需溢流";
    if (flow.rate === null) return "未知";
    const amount = Math.abs(flow.rate) * factor;
    return amount.toLocaleString("zh-CN", { maximumSignificantDigits: 6 }) + "/" + unit;
  }
  function temperature([lo, hi]: [number, number]) {
    return (lo === hi ? lo : lo + "–" + hi) + " °C";
  }
  function location(port: Connection) {
    const label = "side" in port ? cardinal[port.side] + "侧" : entity(port.name);
    return label + "　" + (port.x - box.min_x) + ", " + (port.y - box.min_y);
  }
  const entity = (key: string) => runtime.localizedName("entity", key);
  function name(flow: DualVar) {
    const p = presentFlow(flow, (kind, key) => runtime.localizedName(kind, key));
    return [p.label, ...p.qualifiers].join(" · ");
  }
</script>

{#snippet material(flow: BlueprintPortFlow)}
  <Icon type={flow.resource.kind} name={flow.resource.name} size={20} />
  <span class="resource">
    <strong>{resourceName(flow.resource)}</strong>
    {#if flow.temperature}<small>{temperature(flow.temperature)}</small>{/if}
  </span>
  <span class="rate">{rate(flow)}</span>
{/snippet}

{#snippet totals(name: string, entries: BlueprintPortFlow[])}
  {#if entries.length}
    <div class="totals">
      <h4>{name}</h4>
      {#each entries as entry}
        <div class="flow">{@render material(entry)}</div>
      {/each}
    </div>
  {/if}
{/snippet}

<div class="results">
  <div class="metrics">
    <div><span>生产区</span><strong>{box.width} × {box.height}</strong></div>
    <div><span>占地</span><strong>{box.area.toLocaleString()} 格</strong></div>
    <div><span>机器占地率</span><strong>{(100 * data.machine_area / box.area).toFixed(1)}%</strong></div>
    <div><span>机器 / 信标</span><strong>{data.total_machines} / {data.total_beacons}</strong></div>
    {#if independent}
      <div><span>设备组 / 回路</span><strong>{data.installations.length} / {data.circuits.length}</strong></div>
    {:else}
      <div title="按物料、品质和进出方向分别向上取整，不含流体管和零流量溢流口">
        <span>计划带数 / 下限</span><strong>{data.actual_belts} / {data.minimum_belts}</strong>
      </div>
    {/if}
  </div>
  <nav aria-label="查看生成结果">
    <button type="button" aria-pressed={section === "map"} onclick={() => (section = "map")}>
      布局与接驳　{inbound} 入 {data.connections.length - inbound} 出{#if bins.length} · {bins.length} 箱{/if}
    </button>
    <button type="button" aria-pressed={section === "report"} onclick={() => (section = "report")}>
      启动与校验{#if data.warnings.length}<span class="warn">　{data.warnings.length} 条提醒</span>{/if}
    </button>
  </nav>
  {#if section === "map"}
    {#if data.offsite.length}
      <button type="button" class="seed" onclick={() => (section = "report")}>
        已布置 {cut.onsite.length} 项生产活动，另有 {data.offsite.length} 项场外负载　查看边界 →
      </button>
    {/if}
    {#if data.cold_start_loops.length}
      <button type="button" class="seed" onclick={() => (section = "report")}>
        检测到 {data.cold_start_loops.length} 组回供环，启动前需投放物料　查看用量 →
      </button>
    {/if}
    <div class="map-body">
      <BlueprintMap {data} bind:focused />
      <div class="ports">
        <div class="port-head">
          <strong>物理接口{bins.length ? "与成品箱" : ""}</strong>
          {#if intake || outlet}
            <small>{[intake && cardinal[intake] + "侧进料", outlet && cardinal[outlet] + "侧出带"].filter(Boolean).join(" · ")}</small>
          {/if}
          <small>选中定位 · 生产区左上角为 (0, 0)</small>
          {#if data.connections.length + bins.length > 6}
            <input type="search" aria-label="筛选接口" placeholder="按物料筛选" bind:value={query} />
          {/if}
        </div>
        <div class="port-list">
          {#each rows as port}
            <button type="button" class="port" aria-pressed={port === focused}
              onclick={() => (focused = port === focused ? null : port)}>
              <span class="flow">{@render material(port.flow)}</span>
              <small>
                {#if "side" in port}
                  <span class:out={port.output}>{port.output ? "输出" : "输入"} · {port.flow.resource.kind === "fluid" ? "管" : "带"}</span>
                {:else}
                  <span class="out">装箱</span>
                {/if}
                {location(port)}
              </small>
            </button>
          {:else}
            <p>{independent && !query ? "此区没有带或管道接驳。可在「启动与校验」中查看设备和负载。" : "没有匹配的接口。"}</p>
          {/each}
        </div>
      </div>
    </div>
    <div class="footnote">
      <span>生产区 {data.production_entities.toLocaleString()} 实体 · {data.production_poles} 电杆 · {data.production_wires} 接线{#if data.total_roboports} · {data.total_roboports} 座机器人指令平台{/if}</span>
      {#if data.total_entities > data.production_entities}
        <span>含附加设施导出 {data.bounding_box.width} × {data.bounding_box.height} 格</span>
      {/if}
    </div>
  {:else}
    <div class="report">
      {#each data.cold_start_loops as loop}
        <section>
          <h3>启动投料</h3>
          {#each loop.seeds as item}
            <div class="supply">
              <Icon type={item.resource.kind} name={item.resource.name} size={24} />
              <div><strong>{resourceName(item.resource)} × {item.machines * item.per_machine}</strong>
                <p>{runtime.localizedName("recipe", item.recipe)} · {item.machines} 台 {entity(item.machine)}，每台{item.fuel ? "燃料槽" : "原料槽"}放 {item.per_machine} 个</p>
              </div>
            </div>
          {:else}<p>首先放入 {resourceName(loop.suggested_seed)}。</p>{/each}
        </section>
      {/each}
      {#if data.warnings.length}
        <section class="warnings">
          <h3>接入提醒</h3>
          {#each data.warnings as note}<p>{note}</p>{/each}
        </section>
      {/if}
      {#if data.beacon_adjustments?.length}
        <section>
          <h3>信标与产能</h3>
          <p>按每道工序原配置的满载机器折算。各台负载已经按新速度分配，物料投入与产出不变。用电和污染可能变化。</p>
          {#each data.beacon_adjustments as row}
            {@const assigned = assignedCapacity(row.receivers)}
            <details class="capacity">
              <summary>
                <strong>{runtime.localizedName("recipe", row.recipe)}</strong>
                · 原每台 {row.planned_coverage} 座
                · 需求 {compactNumber(row.required)} 台，装机折合 {compactNumber(row.installed)} 台
              </summary>
              <dl>
                {#each row.receivers as r, i}
                  <dt>第 {i + 1} 台</dt>
                  <dd>
                    覆盖 {r.coverage} 座 · 相对产能 {percent(r.relative_capacity)} · 计划负载 {percent(r.utilization)}
                    {#if receiverCenter(r)}
                      <button type="button" class="locate" aria-label={"在蓝图定位第 " + (i + 1) + " 台机器"}
                        onclick={() => { focused = r; section = "map"; }}>定位</button>
                    {/if}
                  </dd>
                {/each}
                <dt>分配合计</dt>
                <dd>相对产能 × 计划负载求和，{assigned === null ? "未知" : "折合 " + compactNumber(assigned) + " 台"}</dd>
              </dl>
            </details>
          {/each}
        </section>
      {/if}
      <section>
        <h3>生成记录</h3>
        <dl>
          <dt>规划器</dt><dd title={data.planner.id}>{data.planner.label}</dd>
          {#if cut.planet || cut.surface}<dt>位置</dt><dd>{[cut.planet, cut.surface].filter(Boolean).join(" · ")}</dd>{/if}
          {#if !independent}
            <dt>搜索</dt><dd>摆位预算 {options.placement_trials} 次，种子 {options.layout_seed}，完成布线 {data.routed_candidates} 个，超限 {data.rejected_by_limits} 个</dd>
            <dt>设备</dt><dd>{data.total_machines} 台生产设备，较求解量逐项取整增加 {data.additional_machines} 台</dd>
          {/if}
          {#if intake}
            <dt>输入侧</dt><dd>全部 {inbound} 个输入位于{cardinal[intake]}侧{options.input_side === "same" ? "（自动选边）" : ""}</dd>
          {/if}
          {#if outlet}
            <dt>输出侧</dt><dd>全部 {belts.length} 条出料带位于{cardinal[outlet]}侧{options.output_side === "same" ? "（自动选边）" : ""}</dd>
          {/if}
          {#if bins.length}
            <dt>成品箱</dt><dd>{bins.length} 个。请定期取走成品，箱满会阻塞生产。</dd>
          {/if}
          {#if options.roboport}
            <dt>机器人指令平台</dt><dd>{entity(options.roboport.name)} × {data.total_roboports} · 建筑半径 {compactNumber(options.roboport.construction_radius)} 格 · 已联网并覆盖生产实体</dd>
          {/if}
          {#if data.total_beacons > 0 || data.beacon_adjustments?.length}
            <dt>信标</dt><dd>{data.total_beacons} 座 · {options.fixed_beacons ? "固定覆盖" : data.beacon_adjustments?.length ? "已按产能调整覆盖" : "保持原覆盖"}</dd>
          {/if}
          {#if !independent && options.belt_name && options.belt_items_per_sec != null}
            <dt>带速</dt><dd>{entity(options.belt_name)} · {options.stack_size} 层 · {compactNumber(options.belt_items_per_sec)} 件/s</dd>
            {#if options.underground_name && options.splitter_name}
              <dt>输送</dt><dd>{entity(options.underground_name)} · {entity(options.splitter_name)}</dd>
            {/if}
          {/if}
          {#if !independent && (options.inserter_name || options.long_inserter_name || options.output_inserter_name)}
            <dt>机械臂</dt><dd>{#if options.inserter_quality}{runtime.localizedName("quality", options.inserter_quality)} · {/if}
              {[options.inserter_name, options.long_inserter_name].flatMap(id => id ? [entity(id)] : []).join(" · ")}
              {#if options.output_inserter_name} · 出料 {entity(options.output_inserter_name)}{/if}</dd>
          {/if}
          {#if data.total_poles && options.pole_name}<dt>电杆</dt><dd>{entity(options.pole_name)}{#if options.pole_quality}（{runtime.localizedName("quality", options.pole_quality)}）{/if}</dd>{/if}
          <dt>导出</dt><dd>{data.bounding_box.width} × {data.bounding_box.height} 格 · {data.total_entities} 实体 · {data.total_poles} 电杆 · {data.total_wires} 接线</dd>
          <dt>静态校验</dt><dd>电网 {verification.power_grid_components} 个，{#if verification.max_pipe_extent > 0}最长管网 {verification.max_pipe_extent} 格（按各段上限核验），{/if}蓝图回读{verification.roundtrip_ok ? "通过" : "失败"}</dd>
          <dt>活动覆盖</dt><dd>{data.covers_all_activities ? "全部活动已布置并通过静态校验" : data.offsite.length ? `尚有 ${data.offsite.length} 项场外活动` : "尚未通过全部静态校验"}</dd>
        </dl>
        <p>{data.verification_summary}</p>
        {#each data.assumptions as assumption}<p>{assumption}</p>{/each}
        {#if verification.pipeline_extent_exceeded}<p class="warn">{verification.pipeline_extent_exceeded}</p>{/if}
        {#each [verification.site_errors ?? [], verification.tile_collisions, verification.unpowered_entities, verification.invalid_wires,
          verification.invalid_inserters, verification.unpaired_undergrounds, verification.item_transport_errors,
          verification.fluid_transport_errors, verification.uncovered_beacons, verification.beacon_count_mismatches].flat() as warning}
          <p class="warn">{warning}</p>
        {/each}
      </section>
      {#if data.effects?.recipes.length}
        <section>
          <h3>实际部署负载</h3>
          <p>原解与布局均按满载台数折算。组数包含拆分或分时共用的机器组。</p>
          {#each data.effects.recipes as row}
            <p>#{row.mechanic} · {runtime.localizedName("recipe", row.recipe.id)}
              ({runtime.localizedName("quality", row.recipe.quality || "normal")}) ·
              {entity(row.machine.id)} ({runtime.localizedName("quality", row.machine.quality || "normal")}) ·
              {row.groups} 组 · 原解 {compactNumber(row.solved)} 台 → 布局 {compactNumber(row.duty)} 台</p>
          {/each}
          {#if data.effects.changes.length}
            <h4>相对原解的净产出变化</h4>
            <p>按实际安装的机器与信标持续通电估算，负值表示净产出减少。未计物流和控制设备的功耗。</p>
            {#each data.effects.changes as change}
              {#if change.rate != null}
                <p>{name(change.flow)} · {change.rate < 0 ? "−" : "+"}{networkRate(change.flow, change.rate, timeScale)}</p>
              {/if}
            {/each}
          {/if}
        </section>
      {/if}
      {#if !independent}
        <section>
        <h3>接驳计划</h3>
        <div class="flows">
          {@render totals("生产区进料", [...ports.external_items, ...ports.external_fluids])}
          {@render totals("目标", ports.target_outputs)}
          {@render totals("溢流", [...ports.overflow_items, ...ports.overflow_fluids])}
          {@render totals("送往场外", [...ports.terrain_demand_items, ...ports.terrain_demand_fluids])}
        </div>
        </section>
      {/if}
      {#each [data.installations, data.offsite] as group, index}
        {#if group.length}
          <section>
            <h3>{index ? "场外负载 · 未布置" : "独立设备"}</h3>
            {#if !index}
              <p>台数按连续负载或库存容量核对。静态校验不保证逐帧调度、批次同步或启动时的储能。</p>
            {/if}
            {#each group as entry}
              <details open={group.length <= 4}>
                <summary>#{entry.mechanic} · {mechanicKindLabels[entry.kind] ?? entry.kind}
                  · {entry.kind === "spoil" ? "待腐库存" : "求解用量"} {compactNumber(entry.amount)}</summary>
                {#if entry.contract}<p>设备契约 · {entry.contract}</p>{/if}
                {#each entry.devices as d}
                  <p>{entity(d.entity.id)} · {runtime.localizedName("quality", d.entity.quality || "normal")}
                    · 需求 {compactNumber(d.equivalents)} 台{#if d.placements.length} · 布置 {d.placements.length} 台{/if}</p>
                {/each}
                {#each entry.ports as p}
                  {#if p.rate == null}
                    <p class="warn">{name(p.flow)} · 速率无效</p>
                  {:else}
                    <p>{p.rate < 0 ? "输入" : "输出"} · {name(p.flow)}　{networkRate(p.flow, p.rate, timeScale)}</p>
                  {/if}
                {/each}
              </details>
            {/each}
          </section>
        {/if}
      {/each}
      {#if data.circuits.length}
        <section>
          <h3>独立流体回路</h3>
          {#each data.circuits as c}
            <p>{name(c.flow)}　{c.entities.length} 台 · {c.links.length} 处直连 · 跨 {c.extent} 格 ·
              {#if c.rate == null}
                <span class="warn">回路速率无效</span>
              {:else if c.access}
                {c.rate > 0 ? "排出" : "供入"} {networkRate(c.flow, c.rate, timeScale)}，
                接管格 {c.access.tile[0] - box.min_x}, {c.access.tile[1] - box.min_y}
              {:else}内部平衡{/if}
            </p>
          {/each}
        </section>
      {/if}
      <section>
        <h3>求解边界</h3>
        <p>区内投入与产出含内部循环。场外净产出为正，净需求为负。求解净值还计入温度等抽象转换。</p>
        {#if cut.transfers?.length}
          <p>下列转换属于全厂求解，仍需核对区内设备和外接条件。</p>
          <ResourceTransfers transfers={cut.transfers} {timeScale} />
        {/if}
        {#if cut.allocated.length}<p>{cut.allocated.length} 项燃料转换已计入消耗设备。</p>{/if}
        {#each cut.fuel_assignments as fuel}
          <p>{fuel.source == null ? "外供能量折算" : "#" + fuel.source} → #{fuel.consumer} · {name(fuel.fuel)}
            {#if fuel.rate != null && fuel.watts != null}
              {networkRate(fuel.fuel, fuel.rate, timeScale)} · {networkRate("Electricity", fuel.watts, timeScale)}
            {/if}
          </p>
        {/each}
        {#each cut.flows as flow}
          <p>{name(flow.flow)}
            {#if flow.input} · 入 {networkRate(flow.flow, flow.input, timeScale)}{/if}
            {#if flow.output} · 出 {networkRate(flow.flow, flow.output, timeScale)}{/if}
            {#if flow.offsite} · 场外 {flow.offsite > 0 ? "+" : "−"}{networkRate(flow.flow, flow.offsite, timeScale)}{/if}
            {#if flow.goal != null} · 目标 {flow.goal < 0 ? "−" : ""}{networkRate(flow.flow, flow.goal, timeScale)}{/if}
            {#if flow.solved != null} · 求解净值 {flow.solved < 0 ? "−" : ""}{networkRate(flow.flow, flow.solved, timeScale)}{/if}
          </p>
        {/each}
      </section>
    </div>
  {/if}
</div>

<style>
  .capacity { padding-block: 5px; }
  .capacity summary { cursor: pointer; line-height: 1.7; }
  .capacity dl { margin: 5px 0 0 16px; }
  .results { padding: 16px 18px; flex: 1; min-height: 0; display: flex; flex-direction: column; gap: 12px; }
  .metrics { display: flex; justify-content: space-between; gap: 10px; flex-wrap: wrap; }
  .metrics span { color: var(--muted); font-size: 11px; }
  .metrics strong { display: block; margin-top: 3px; font: 600 clamp(15px, 1.5vw, 22px)/1.3 var(--mono); }
  .metrics div:first-child strong { color: var(--ok); }
  button { cursor: pointer; border: none; background: none; }
  nav { display: flex; gap: 18px; border-bottom: 1px solid var(--line); }
  nav button { border-bottom: 2px solid transparent; padding: 5px 0 9px; color: var(--muted); }
  nav button[aria-pressed="true"] { color: var(--text); border-color: var(--accent); font-weight: 600; }
  .warn, .warnings h3 { color: var(--warn); }
  .seed { text-align: left; background: var(--warn-dim); border: 1px solid var(--warn-line); border-radius: 6px; padding: 7px 10px; color: var(--warn); }
  .map-body { display: grid; flex: 1; min-height: 210px; grid-template-columns: minmax(0,1fr) minmax(215px,26%); gap: 12px; }
  .ports { overflow: hidden; display: flex; flex-direction: column; border-radius: 8px; border: 1px solid var(--line); }
  .port-head { display: grid; gap: 5px; padding: 10px; background: var(--panel-elev); }
  .port-head small, p { color: var(--muted); font-size: 11px; }
  .port-head input { background: var(--input-bg); border: 1px solid var(--line-strong); border-radius: 5px; width: 100%; padding: 5px; }
  .port-list { overflow: auto; min-height: 0; }
  .port-list p { margin: 12px; }
  .port { padding: 9px 10px; display: grid; gap: 5px; width: 100%; text-align: left; border-top: 1px solid var(--line); }
  .port:hover, .port[aria-pressed="true"] { background: var(--card-hover); }
  .port[aria-pressed="true"] { box-shadow: inset 3px 0 var(--ok); }
  .port > small { color: var(--muted); display: flex; justify-content: space-between; gap: 6px; font-size: 11px; }
  .port > small span { color: var(--ok); }
  .port > small span.out { color: var(--warn); }
  .flow, .supply { display: flex; align-items: center; gap: 7px; min-width: 0; }
  .resource { display: grid; gap: 2px; flex: 1; overflow-wrap: anywhere; }
  .resource small { color: var(--muted); }
  .rate { font-family: var(--mono); font-size: 11px; }
  .footnote { color: var(--muted); font-size: 11px; display: flex; justify-content: space-between; gap: 6px; flex-wrap: wrap; }
  .locate { color: var(--ok); text-decoration: underline; text-underline-offset: 2px; padding: 2px 5px; }
  .report { overflow-y: auto; min-height: 0; padding-right: 6px; display: grid; gap: 12px; align-content: start; }
  section { padding: 13px; border: 1px solid var(--line); border-radius: 8px; overflow-wrap: anywhere; }
  .warnings { background: var(--warn-dim); border-color: var(--warn-line); }
  .warnings p { font-size: 12px; color: var(--text); }
  h3, h4 { margin: 0 0 8px; font-size: 13px; }
  h4 { color: var(--muted); font-size: 12px; }
  p { margin: 5px 0; line-height: 1.65; }
  .supply + .supply { margin-top: 8px; }
  dl { display: grid; grid-template-columns: 65px 1fr; gap: 7px; margin: 10px 0; }
  dt { color: var(--muted); }
  dd { margin: 0; }
  .flows { display: grid; grid-template-columns: repeat(auto-fit,minmax(min(205px,100%),1fr)); gap: 15px; }
  .totals .flow { padding: 5px 0; }
  @media (max-width: 940px) {
    .results { padding: 10px; }
    .metrics strong { font-size: 14px; }
    .map-body { grid-template-columns: 1fr; grid-template-rows: minmax(200px,1fr) minmax(145px,36%); min-height: 365px; }
    .port-list { display: grid; grid-template-columns: repeat(auto-fit,minmax(min(202px,100%),1fr)); align-content: start; }
    .port-head { display: flex; flex-wrap: wrap; gap: 6px; align-items: center; padding: 6px 10px; }
    .port-head input { width: 110px; margin-left: auto; }
  }
</style>
