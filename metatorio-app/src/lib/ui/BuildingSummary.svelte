<script lang="ts">
  import { untrack } from "svelte";
  import { runtime } from "$lib/runtime/store.svelte";
  import { networkRate } from "$lib/mechanics/network";
  import { isHeatFlow } from "$lib/dual-var";
  import { locationKey, locationLabel, transportLabel } from "$lib/mechanics/located";
  import type { DualVar, Location, SolarBalance, TimeScale } from "$lib/runtime/types";
  import type { MechanicScope } from "$lib/runtime/mechanic-commands";
  import {
    aggregateBomBucket, bomQuantity, groupEntriesByLocation,
    type ActiveMechanic, type BomBucket, type BomModuleRow, type BomTransportRow,
  } from "$lib/mechanics/bom";
  import HoverIcon from "./HoverIcon.svelte";
  import LocationIcon from "./LocationIcon.svelte";
  import RichText from "./RichText.svelte";

  let { activeEntries, scope, flows, timeScale }: {
    activeEntries: readonly ActiveMechanic[];
    scope: MechanicScope;
    flows: readonly { flow: DualVar; location?: Location; amount: number }[];
    timeScale: TimeScale;
  } = $props();

  let groupByLocation = $state(false);
  let solarBalances = $state<Record<number, SolarBalance | null>>({});
  let unitElectricity = $state<Record<number, number>>({});

  const universeMode = $derived(scope.kind === "universe");
  const environmentKey = $derived(runtime.mechanicEnvironmentKey(scope));

  // 按需拉取太阳能蓄电器配平与各机制单位电功率（仅限 Tauri 环境且静默容错）。
  $effect(() => {
    const address = scope;
    const entries = activeEntries;
    void environmentKey;
    void runtime.flowRevision;

    if (
      entries.length === 0 ||
      typeof window === "undefined" ||
      !("__TAURI_INTERNALS__" in window)
    ) {
      solarBalances = {};
      unitElectricity = {};
      return;
    }

    let alive = true;
    const nextSolar: Record<number, SolarBalance | null> = {};
    const nextElec: Record<number, number> = {};
    solarBalances = {};
    unitElectricity = {};
    // Only solved, positive rows contribute to this bill. A malformed row
    // does not prevent its neighbours from contributing their power totals.
    untrack(() => Promise.all(entries.map(async entry => {
      const [preview, localSolar] = await Promise.all([
        runtime.loadMechanicPreview(address, entry).catch(() => null),
        address.kind !== "universe" && entry.mechanic.type === "solar"
          ? runtime.loadSolarBalance(address, entry).catch(() => null) : null,
      ]);
      const solar = preview?.solar ?? localSolar;
      if (solar) nextSolar[entry.id] = solar;
      let elec = 0;
      for (const f of preview?.flows ?? []) {
        if (f.flow === "Electricity" && Number.isFinite(f.amount)) elec += f.amount;
      }
      if (Math.abs(elec) > 1e-9) nextElec[entry.id] = elec;
    }))).then(() => {
      if (!alive) return;
      solarBalances = nextSolar;
      unitElectricity = nextElec;
    });

    return () => {
      alive = false;
    };
  });

  const globalBucket = $derived(aggregateBomBucket(activeEntries, solarBalances));
  const locationGroups = $derived.by(() => {
    if (!universeMode || !groupByLocation) return [];
    return groupEntriesByLocation(activeEntries)
      .map((group) => ({
        ...group,
        label: locationLabel(group.location, (k, n) => runtime.localizedName(k, n)),
        bucket: aggregateBomBucket(group.entries, solarBalances),
      }))
      .filter(
        (group) =>
          group.bucket.buildings.length > 0 ||
          group.bucket.machineModules.length > 0 ||
          group.bucket.beacons.length > 0,
      );
  });

  const powerOverview = $derived.by(() => {
    let flowNetElec = 0;
    let hasFlowElec = false;
    let netHeat = 0;
    let hasFlowHeat = false;
    const locElec = new Map<string, { location: Location; net: number }>();

    for (const row of flows) {
      if (!Number.isFinite(row.amount)) continue;
      if (row.flow === "Electricity") {
        flowNetElec += row.amount;
        hasFlowElec = true;
        if (row.location) {
          const k = locationKey(row.location);
          const cur = locElec.get(k);
          if (cur) cur.net += row.amount;
          else locElec.set(k, { location: row.location, net: row.amount });
        }
      } else if (isHeatFlow(row.flow)) {
        netHeat += row.amount;
        hasFlowHeat = true;
      }
    }

    let grossGen = 0;
    let grossUse = 0;
    let hasUnitElec = false;
    for (const entry of activeEntries) {
      const unit = unitElectricity[entry.id];
      if (unit == null || !Number.isFinite(unit)) continue;
      hasUnitElec = true;
      const total = unit * entry.amount;
      if (total > 0) grossGen += total;
      else if (total < 0) grossUse += Math.abs(total);
    }

    const netElec = hasFlowElec ? flowNetElec : grossGen - grossUse;
    const perLocation = [...locElec.values()]
      .filter((item) => Math.abs(item.net) >= 1e-3)
      .sort((a, b) => Math.abs(b.net) - Math.abs(a.net));

    return {
      hasPower:
        hasUnitElec ||
        (hasFlowElec && Math.abs(flowNetElec) >= 1e-3) ||
        (hasFlowHeat && Math.abs(netHeat) >= 1e-3),
      hasUnitElec,
      grossGen,
      grossUse,
      netElec,
      netHeat,
      hasHeat: hasFlowHeat && Math.abs(netHeat) >= 1e-3,
      perLocation,
    };
  });

  const logisticsSummary = $derived.by(() => {
    const exports = globalBucket.transports.filter((t) => t.transport === "rocket-export");
    const drops = globalBucket.transports.filter((t) => t.transport === "orbital-drop");
    const sumRate = (rows: readonly BomTransportRow[]) => rows.reduce((s, r) => s + r.rate, 0);
    const distinctItems = (rows: readonly BomTransportRow[]) =>
      new Set(rows.map((r) => `${r.item.id}\0${r.item.quality || "normal"}`)).size;
    return {
      total: globalBucket.transports.length,
      exports,
      drops,
      exportRate: sumRate(exports),
      dropRate: sumRate(drops),
      exportItems: distinctItems(exports),
      dropItems: distinctItems(drops),
    };
  });

  const timeFactor = $derived(
    timeScale === "hours" ? 3600 : timeScale === "minutes" ? 60 : 1,
  );
  const timeSuffix = $derived(
    timeScale === "hours" ? "/h" : timeScale === "minutes" ? "/min" : "/s",
  );

  function formatWatts(watts: number): string {
    return networkRate("Electricity", watts, timeScale);
  }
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
          <span class="bom-exact">{bomQuantity(row.exact)}</span>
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
              <span class="bom-exact">{bomQuantity(row.exact)}</span>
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
  {:else if !compactEmpty}
    <div class="bom-empty-note">未使用机器插件或插件塔。</div>
  {/if}
{/snippet}

<div class="bom-panel">
  {#if universeMode}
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
    {#if universeMode && groupByLocation}
      {#if locationGroups.length > 0}
        <div class="bom-locations">
          {#each locationGroups as group (group.key)}
            <section class="bom-loc-card">
              <div class="bom-loc-head">
                <LocationIcon location={group.location} size={18} />
                <strong>{group.label}</strong>
                <span class="count">{group.bucket.buildings.length} 种建筑</span>
              </div>
              {@render renderBucket(group.bucket, true)}
            </section>
          {/each}
        </div>
      {:else}
        <div class="bom-empty-note">当前启用机制无需放置本地制造机或发电设备。</div>
      {/if}
    {:else}
      {#if globalBucket.buildings.length === 0 && globalBucket.machineModules.length === 0 && globalBucket.beacons.length === 0}
        <div class="bom-empty-note">当前启用机制无需放置制造机或发电设备。</div>
      {:else}
        {@render renderBucket(globalBucket)}
      {/if}
    {/if}

    <div class="bom-block">
      <div class="bom-head">
        <span>能源与星际物流</span>
      </div>
      <div class="bom-stats">
        {#if powerOverview.hasUnitElec && (powerOverview.grossGen > 1e-3 || powerOverview.grossUse > 1e-3)}
          <div class="bom-stat">
            <span>总发电</span>
            <strong class="mono ok">{formatWatts(powerOverview.grossGen)}</strong>
          </div>
          <div class="bom-stat">
            <span>总耗电</span>
            <strong class="mono">{formatWatts(powerOverview.grossUse)}</strong>
          </div>
        {/if}
        {#if powerOverview.hasPower}
          <div class="bom-stat">
            <span>净电力</span>
            <strong
              class="mono"
              class:ok={powerOverview.netElec > 1e-3}
              class:neg={powerOverview.netElec < -1e-3}
            >
              {Math.abs(powerOverview.netElec) < 1e-3
                ? "0 W"
                : `${powerOverview.netElec > 0 ? "+" : "-"}${formatWatts(powerOverview.netElec)}`}
            </strong>
          </div>
        {:else}
          <div class="bom-empty-note">当前无净发电或耗电记录。</div>
        {/if}
        {#if powerOverview.hasHeat}
          <div class="bom-stat">
            <span>净热量</span>
            <strong class="mono" class:ok={powerOverview.netHeat > 1e-3}>
              {powerOverview.netHeat > 0 ? "+" : "-"}{networkRate("Heat", powerOverview.netHeat, timeScale)}
            </strong>
          </div>
        {/if}
      </div>

      {#if universeMode && powerOverview.perLocation.length > 0}
        <div class="bom-subhead">各地点净电力</div>
        <div class="bom-rows">
          {#each powerOverview.perLocation as loc (locationKey(loc.location))}
            <div class="bom-row">
              <LocationIcon location={loc.location} size={16} />
              <span class="bom-name">{locationLabel(loc.location, (k, n) => runtime.localizedName(k, n))}</span>
              <span class="bom-ceil mono" class:ok={loc.net > 1e-3}>
                {loc.net > 0 ? "+" : "-"}{formatWatts(loc.net)}
              </span>
            </div>
          {/each}
        </div>
      {/if}

      {#if logisticsSummary.total > 0}
        <div class="bom-subhead">星际物流汇总</div>
        <div class="bom-stats">
          {#if logisticsSummary.exports.length > 0}
            <div class="bom-stat">
              <span>火箭发运</span>
              <strong class="mono">
                {logisticsSummary.exports.length} 项 · {logisticsSummary.exportItems} 种 · {bomQuantity(logisticsSummary.exportRate * timeFactor)} 件{timeSuffix}
              </strong>
            </div>
          {/if}
          {#if logisticsSummary.drops.length > 0}
            <div class="bom-stat">
              <span>轨道投送</span>
              <strong class="mono">
                {logisticsSummary.drops.length} 项 · {logisticsSummary.dropItems} 种 · {bomQuantity(logisticsSummary.dropRate * timeFactor)} 件{timeSuffix}
              </strong>
            </div>
          {/if}
        </div>
        <div class="bom-rows">
          {#each globalBucket.transports as row (row.id)}
            <div class="bom-row">
              {#if row.location}<LocationIcon location={row.location} size={16} />{/if}
              <HoverIcon
                type="item"
                name={row.item.id}
                detailKind="item"
                quality={row.item.quality}
                size={18}
              />
              <span class="bom-name">
                <RichText text={runtime.richName("item", row.item.id)} />
                <span class="bom-tag">{transportLabel(row.transport)}</span>
              </span>
              <span class="bom-ceil mono">{bomQuantity(row.rate * timeFactor)} 件{timeSuffix}</span>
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
  .bom-stat strong.neg {
    color: var(--text);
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
