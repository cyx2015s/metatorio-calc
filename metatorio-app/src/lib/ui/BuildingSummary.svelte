<script lang="ts">
  import { untrack } from "svelte";
  import { runtime } from "$lib/runtime/store.svelte";
  import { signedWatts, summarizePreviews, watts, type EnergySummary } from "$lib/mechanics/energy-summary";
  import { flowName } from "$lib/display-labels";
  import { dimensionLabel } from "$lib/resource-id";
  import { locationLabel } from "$lib/mechanics/located";
  import { rateUnit, rateFactor } from "$lib/target-rate";
  import { rateMagnitude } from "$lib/flow-rate";
  import type { MechanicSolutionMap } from "$lib/mechanics/workspace";
  import FlowRef from "./FlowRef.svelte";
  import { operatingRate, processCaption, processKey } from "$lib/mechanics/processes";
  import { routeLabel } from "$lib/mechanics/item-route";
  import { variantKey } from "$lib/mechanics/inventory";
  import type { DualVar, TimeScale } from "$lib/runtime/types";
  import type { ScopeAddress } from "$lib/runtime/scope";
  import {
    aggregateBomBucket, bomQuantity, groupEntriesByLocation, transportRows,
    type ActiveMechanic, type BomBucket, type BomModuleRow,
  } from "$lib/mechanics/bom";
  import HoverIcon from "./HoverIcon.svelte";
  import LocationIcon from "./LocationIcon.svelte";
  import RichText from "./RichText.svelte";

  let { activeEntries, scope, solutions, energy, timeScale }: {
    solutions: MechanicSolutionMap;
    activeEntries: readonly ActiveMechanic[];
    scope: ScopeAddress;
    energy: EnergySummary;
    timeScale: TimeScale;
  } = $props();

  let groupByLocation = $state(false);
  let preview = $state.raw<ReturnType<typeof summarizePreviews> | null>(null);

  const multipleSites = $derived(!runtime.localStock);
  const environmentKey = $derived(runtime.mechanicEnvironmentKey(scope));

  // 一次行预览同时给出功率、蓄电器配平和实际启用的插件。
  $effect(() => {
    const address = scope;
    const entries = activeEntries, loads = solutions, home = runtime.defaultLocation;
    void environmentKey;
    void runtime.flowRevision;

    preview = null;
    if (!entries.length || typeof window === "undefined") return;
    if (!("__TAURI_INTERNALS__" in window)) {
      preview = summarizePreviews(entries, []);
      return;
    }

    let alive = true;
    untrack(() => Promise.all(entries.map(entry =>
      runtime.loadMechanicPreview(address, entry).catch(() => null),
    ))).then(rows => {
      if (alive) preview = summarizePreviews(entries, rows, loads, home);
    });

    return () => {
      alive = false;
    };
  });

  const globalBucket = $derived(aggregateBomBucket(activeEntries, preview));
  const locationGroups = $derived.by(() => {
    if (!multipleSites || !groupByLocation) return [];
    return groupEntriesByLocation(activeEntries)
      .map((group) => ({
        ...group,
        label: locationLabel(group.location, (k, n) => runtime.localizedName(k, n)),
        bucket: aggregateBomBucket(group.entries, preview),
      }))
      .filter(
        (group) =>
          group.bucket.buildings.length > 0 ||
          group.bucket.machineModules.length > 0 ||
          group.bucket.beacons.length > 0,
      );
  });

  function powerLabel(flow: DualVar) {
    // 避免近似显示把相邻热级写成相同温度。
    if (typeof flow !== "string" && flow.HeatAt?.temperature != null) {
      return `热量（${flow.HeatAt.temperature} ℃）`;
    }
    return flowName(flow, (kind, name) => runtime.localizedName(kind, name));
  }

  const transports = $derived(transportRows(activeEntries, runtime.processes));
  const logisticsSummary = $derived.by(() => {
    const groups = new Map<string, {caption: string; rows: number; items: Set<string>; rate: number | undefined}>();
    for (const {process, machine, item, rate} of transports) {
      const id = processKey(process);
      let group = groups.get(id);
      if (!group) {
        group = {caption: processCaption(process, machine, runtime.processes), rows: 0, items: new Set(), rate: 0};
        groups.set(id, group);
      }
      group.rows++;
      group.items.add(variantKey(item));
      group.rate = group.rate == null || rate == null ? undefined : group.rate + rate;
    }
    return groups;
  });

  const timeFactor = $derived(rateFactor(timeScale));
  const timeSuffix = $derived(rateUnit(timeScale));
  const crossings = $derived(activeEntries.filter(entry => preview?.crossings.has(entry.id)));
</script>

{#snippet moduleList(
  rows: readonly BomModuleRow[],
  kind: "module" | "beacon",
  unitLabel: string,
  approx = false,
  iconSize = 20,
)}
  <div class="bom-rows">
    {#each rows as row (row.key)}
      <div class="bom-row">
        <HoverIcon
          type={kind === "beacon" ? "entity" : "item"}
          name={row.id}
          detailKind={kind}
          quality={row.quality}
          size={iconSize}
        />
        <span class="bom-name">
          <RichText text={runtime.richName(kind, row.id)} />
          {#if row.quality !== "normal"}
            <span class="bom-tag">{runtime.localizedName("quality", row.quality)}</span>
          {/if}
        </span>
        <span class="bom-counts mono">
          <span class="bom-exact" title={String(row.exact)}>{bomQuantity(row.exact)}</span>
          <span class="bom-ceil">{approx ? `~${row.ceil}` : row.ceil} {unitLabel}</span>
        </span>
      </div>
    {/each}
  </div>
{/snippet}

{#snippet renderBucket(bucket: BomBucket, compactEmpty = false)}
  {#if bucket.buildings.length > 0}
    <div class="bom-block">
      <div class="bom-head">
        <span>机器与装置</span>
        <span class="count">{bucket.buildings.length} 种</span>
      </div>
      <div class="bom-rows">
        {#each bucket.buildings as row (row.key)}
          <div class="bom-row">
            <HoverIcon
              type="entity"
              name={row.id}
              detailKind={row.kind}
              quality={row.quality}
              size={22}
            />
            <span class="bom-name">
              <RichText text={runtime.richName(row.kind, row.id)} />
              {#if row.quality !== "normal"}
                <span class="bom-tag">{runtime.localizedName("quality", row.quality)}</span>
              {/if}
              {#if row.estimated}
                <span class="bom-tag muted">估算</span>
              {/if}
            </span>
            <span class="bom-counts mono">
              <span class="bom-exact" title={String(row.exact)}>{bomQuantity(row.exact)}</span>
              <span class="bom-ceil">{row.ceil} 台</span>
            </span>
          </div>
        {/each}
      </div>
    </div>
  {/if}

  {#if bucket.machineModules.length > 0 || bucket.beacons.length > 0}
    <div class="bom-block">
      <div class="bom-head">
        <span>插件与插件塔</span>
        <span class="count">
          {bucket.machineModules.length + bucket.beacons.length} 项
        </span>
      </div>
      {#if bucket.machineModules.length > 0}
        <div class="bom-subhead">机器插件需求</div>
        {@render moduleList(bucket.machineModules, "module", "个")}
      {/if}
      {#if bucket.beacons.length > 0}
        <div class="bom-subhead">
          <span>插件塔</span>
          <span class="bom-estimate-note">按共享系数 / 机台估算</span>
        </div>
        {@render moduleList(bucket.beacons, "beacon", "座", true)}
        {#if bucket.beaconModules.length > 0}
          <div class="bom-subhead">
            <span>塔内插件</span>
            <span class="bom-estimate-note">按共享系数估算</span>
          </div>
          {@render moduleList(bucket.beaconModules, "module", "个", true, 18)}
        {/if}
      {/if}
    </div>
  {:else if !compactEmpty && preview && !preview.missing}
    <div class="bom-empty-note">未使用机器插件或插件塔。</div>
  {/if}
{/snippet}

<div class="bom-panel">
  {#if multipleSites}
    <div class="bom-toolbar">
      <div class="bom-seg" role="group" aria-label="建筑清单分组方式">
        <button
          type="button"
          class="seg-btn"
          class:active={!groupByLocation}
          aria-pressed={!groupByLocation}
          onclick={() => (groupByLocation = false)}
        >全局汇总</button>
        <button
          type="button"
          class="seg-btn"
          class:active={groupByLocation}
          aria-pressed={groupByLocation}
          onclick={() => (groupByLocation = true)}
        >按地点分组</button>
      </div>
      <span class="count">{activeEntries.length} 项启用</span>
    </div>
  {/if}

  {#if activeEntries.length === 0}
    <div class="empty-hint">暂无有效建筑需求（所有机制未启用或求解用量为 0）。</div>
  {:else}
    {#if globalBucket.buildings.length}
      <div class="bom-explanation">小数为折算用量，设备台数按每道工序分别向上取整。</div>
      {#if globalBucket.beacons.length}
        <div class="bom-explanation">塔数按整机台数和平均覆盖估算，至少满足单机配置。各地点、塔型、品质和装配分别取整后汇总，未验证布局。</div>
      {/if}
    {/if}
    {#if !preview}
      <div class="bom-explanation">正在核对设备功率、蓄电器与插件配置…</div>
    {:else if preview.missing}
      <div class="bom-explanation">{preview.missing} 项预览不可用，设备功率、蓄电器和插件清单可能不完整。</div>
    {/if}
    {#if preview?.restricted}
      <div class="bom-explanation">{preview.restricted} 项活动保留了当前机器不接收的插件或插件塔，清单已排除这些配置。</div>
    {/if}
    {#if multipleSites && groupByLocation}
      {#if locationGroups.length > 0}
        <div class="bom-locations">
          {#each locationGroups as group (group.key)}
            <section class="bom-loc-card">
              <div class="bom-loc-head">
                {#if group.location}<LocationIcon location={group.location} size={18} caption={false} />{/if}
                <strong>{group.label}</strong>
                <span class="count">{group.bucket.buildings.length} 种建筑</span>
              </div>
              {@render renderBucket(group.bucket, true)}
            </section>
          {/each}
        </div>
      {:else}
        <div class="bom-empty-note">没有绑定到各站点的主设备。</div>
      {/if}
    {:else}
      {#if globalBucket.buildings.length === 0 && globalBucket.machineModules.length === 0 && globalBucket.beacons.length === 0}
        <div class="bom-empty-note">没有单独绑定主设备。运输设施等附属设备未计入台数。</div>
      {:else}
        {@render renderBucket(globalBucket)}
      {/if}
    {/if}
  {/if}

  {#if activeEntries.length || energy.ports.length}
    <div class="bom-block">
      <div class="bom-head">
        <span>能源与跨站生产</span>
      </div>
      {#if preview && (preview.generated || preview.consumed)}
        <div class="bom-stats">
          <div class="bom-stat">
            <span>电力输出估算</span>
            <strong class="mono ok">{watts(preview.generated)}</strong>
          </div>
          <div class="bom-stat">
            <span>电力输入估算</span>
            <strong class="mono">{watts(preview.consumed)}</strong>
          </div>
        </div>
        <div class="bom-explanation">按实际负荷折算各端口，跨站输电会同时产生输入和输出。</div>
      {/if}

      {#if energy.ports.length}
        <div class="bom-subhead">求解净电力与热量</div>
        <div class="bom-explanation">正值为净产出，负值为净消耗。已计入资源转换，外供和处置另列。</div>
        <div class="bom-rows" role="group" aria-label="求解净电力与热量">
          {#each energy.ports as port (port.key)}
            {@const label = powerLabel(port.flow)}
            <div class="bom-row">
              {#if port.location}
                <LocationIcon location={port.location} size={16} caption={false} />
              {/if}
              <span class="bom-name power-label">
                {port.location ? locationLabel(port.location, (k, n) => runtime.localizedName(k, n)) + " · " + label : label} {dimensionLabel(port.dimensions)}
              </span>
              <span class="bom-ceil mono" class:ok={port.amount > 0}>{signedWatts(port.amount)}</span>
            </div>
          {/each}
        </div>
      {:else}
        <div class="bom-empty-note">未见显著的净电力或热量。</div>
      {/if}

      {#if crossings.length}
        <section class="crossings" aria-label="跨站收支">
          <div class="bom-subhead">跨站收支 · {crossings.length} 项</div>
          <div class="bom-explanation">按求解负荷统计各站的实际输入和输出，周期活动显示平均执行频率。</div>
          {#each crossings as row (row.id)}
            {@const m = row.mechanic}
            {@const mode = m.process && runtime.processes.lookup(m.process)}
            {@const rate = operatingRate(mode, row.amount, timeScale)}
            <details open={crossings.length <= 3}>
              <summary>{m.process ? processCaption(m.process, m.machine, runtime.processes) : "机制 " + row.id}
                {#if rate}<b class="mono">{rate}</b>{/if}
              </summary>
              {#each preview?.crossings.get(row.id) ?? [] as port}
                <div class="bom-row">
                  <span class="site">{locationLabel(port.location, (k,n) => runtime.localizedName(k,n))}</span>
                  <span class="bom-name"><FlowRef flow={port.flow} dimensions={port.dimensions}
                    grow size={16} flowRate={port.amount} rateBasis="solution"/></span>
                  <span class="bom-ceil mono" class:ok={port.amount > 0}>
                    {Number.isFinite(port.amount) ? (port.amount < 0 ? "−" : "+") + rateMagnitude(port.flow, port.amount, timeScale) : "—"}
                  </span>
                </div>
              {/each}
            </details>
          {/each}
        </section>
      {/if}

      {#if logisticsSummary.size > 0}
        <div class="bom-subhead">名义运量</div>
        <div class="bom-explanation">按工艺标定的运量和实际负荷折算。额外端口的产耗反映在流平衡中。</div>
        <div class="bom-stats">
          {#each logisticsSummary as [key, group] (key)}
            <div class="bom-stat">
              <span>{group.caption}</span>
              <strong class="mono">
                {group.rows} 项 · {group.items.size} 种 · {group.rate == null ? "—" : bomQuantity(group.rate * timeFactor)} 件{timeSuffix}
              </strong>
            </div>
          {/each}
        </div>
        <div class="bom-rows">
          {#each transports as row (row.id)}
            <div class="bom-row">
              {#if row.location}<LocationIcon location={row.location} size={16} caption={false} />{/if}
              <HoverIcon
                type="item"
                name={row.item.id}
                detailKind="item"
                quality={row.item.quality}
                size={18}
              />
              <span class="bom-name">
                <RichText text={runtime.richName("item", row.item.id)} />
                <span class="bom-tag">{logisticsSummary.get(processKey(row.process))?.caption}</span>
                {routeLabel(runtime.processes.lookup(row.process)?.route, row.location, row.peer, (k,n) => runtime.localizedName(k,n))}
              </span>
              <span class="bom-ceil mono">{row.rate == null ? "—" : bomQuantity(row.rate * timeFactor)} 件{timeSuffix}</span>
            </div>
          {/each}
        </div>
      {/if}
    </div>
  {/if}
</div>

<style>
  .bom-panel {
    display: grid;
    gap: 12px;
  }
  .bom-toolbar {
    display: flex;
    align-items: center;
    justify-content: space-between;
    gap: 8px;
  }
  .bom-seg {
    display: inline-flex;
    padding: 2px;
    background: var(--panel-elev);
    border: 1px solid var(--line);
    border-radius: var(--radius-sm);
  }
  .seg-btn {
    padding: 3px 8px;
    color: var(--muted);
    background: transparent;
    border: 0;
    border-radius: 3px;
    font-size: 10.5px;
    font-weight: 600;
    cursor: pointer;
    transition: color var(--transition-fast, 120ms ease), background-color var(--transition-fast, 120ms ease);
  }
  .seg-btn:hover {
    color: var(--text);
  }
  .seg-btn.active {
    color: var(--text);
    background: var(--card);
    box-shadow: var(--shadow-sm, none);
  }
  .bom-explanation {
    color: var(--muted);
    font-size: 12px;
    line-height: 1.5;
  }
  .crossings { display:grid; gap:5px; min-width:0; }
  .crossings details { border-top: 1px solid var(--line); padding-block:4px; }
  .crossings summary { cursor:pointer; font-size:11.5px; overflow-wrap:anywhere; line-height:1.5; }
  .crossings summary b { display:inline-block; color:var(--accent); }
  .crossings .site { color:var(--muted); font-size:10px; flex:0 1 26%; overflow-wrap:anywhere; }
  .bom-block {
    display: grid;
    gap: 6px;
  }
  .bom-head {
    display: flex;
    align-items: center;
    justify-content: space-between;
    gap: 8px;
    padding-bottom: 4px;
    border-bottom: 1px solid var(--line);
    color: var(--text);
    font-size: 11px;
    font-weight: 650;
    letter-spacing: 0.03em;
  }
  .bom-subhead {
    display: flex;
    align-items: center;
    justify-content: space-between;
    gap: 6px;
    margin-top: 2px;
    color: var(--muted);
    font-size: 10px;
    font-weight: 600;
  }
  .bom-estimate-note {
    color: var(--faint);
    font-weight: 450;
    font-size: 9.5px;
  }
  .bom-rows {
    display: grid;
    gap: 2px;
  }
  .bom-row {
    display: flex;
    align-items: center;
    gap: 6px;
    min-width: 0;
    padding: 3px 5px;
    border-radius: var(--radius-sm);
    transition: background-color var(--transition-fast, 120ms ease);
  }
  .bom-row:hover {
    background: var(--card-hover);
  }
  .bom-name {
    flex: 1 1 auto;
    min-width: 0;
    display: flex;
    align-items: center;
    gap: 4px;
    overflow: hidden;
    text-overflow: ellipsis;
    white-space: nowrap;
    font-size: 11.5px;
  }
  .bom-name :global(.rich-text) {
    overflow: hidden;
    text-overflow: ellipsis;
    white-space: nowrap;
  }
  .bom-tag {
    flex: 0 0 auto;
    padding: 0 4px;
    border: 1px solid var(--line);
    border-radius: 3px;
    color: var(--muted);
    font-size: 9px;
    line-height: 1.35;
  }
  .bom-tag.muted {
    color: var(--faint);
  }
  .bom-counts {
    display: inline-flex;
    align-items: baseline;
    gap: 6px;
    flex: 0 0 auto;
    white-space: nowrap;
  }
  .bom-exact {
    color: var(--muted);
    font-size: 10.5px;
  }
  .bom-ceil {
    color: var(--text);
    font-size: 11px;
    font-weight: 700;
    white-space: nowrap;
  }
  .bom-ceil.ok, .bom-stat strong.ok {
    color: var(--ok);
  }
  .bom-name.power-label {
    display: block;
    white-space: normal;
    overflow-wrap: anywhere;
  }
  .bom-locations {
    display: grid;
    gap: 10px;
  }
  .bom-loc-card {
    display: grid;
    gap: 8px;
    padding: 8px;
    background: var(--panel-elev);
    border: 1px solid var(--line);
    border-radius: var(--radius-sm);
  }
  .bom-loc-head {
    display: flex;
    align-items: center;
    gap: 6px;
    font-size: 11.5px;
  }
  .bom-loc-head strong {
    flex: 1;
    min-width: 0;
    overflow: hidden;
    text-overflow: ellipsis;
    white-space: nowrap;
  }
  .bom-stats {
    display: grid;
    gap: 4px;
  }
  .bom-stat {
    display: flex;
    align-items: baseline;
    justify-content: space-between;
    gap: 8px;
    padding: 3px 6px;
    background: var(--panel-elev);
    border: 1px solid var(--line);
    border-radius: var(--radius-sm);
    font-size: 10.5px;
  }
  .bom-stat > span {
    color: var(--muted);
    flex: 0 0 auto;
  }
  .bom-stat > strong {
    text-align: right;
    font-size: 11px;
    font-weight: 650;
    overflow-wrap: anywhere;
  }
  .count {
    font-family: var(--mono);
    font-variant-numeric: tabular-nums;
    font-size: 10px;
    color: var(--faint);
  }
  .mono {
    font-family: var(--mono);
    font-variant-numeric: tabular-nums;
  }
  .bom-empty-note, .empty-hint {
    padding: 6px 0;
    color: var(--faint);
    font-size: 10.5px;
    line-height: 1.45;
  }
  .empty-hint {
    padding: 16px 0;
    text-align: center;
  }
</style>
