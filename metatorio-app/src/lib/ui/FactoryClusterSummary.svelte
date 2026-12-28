<script lang="ts">
  import { untrack } from "svelte";
  import {
    parseClusterKey,
    summarizeClusterMembers,
    type ActiveClusterZone,
  } from "$lib/cluster";
  import { mechanicPrototype } from "$lib/display-labels";
  import { compactNumber } from "$lib/format";
  import { mechanicPrimary, mechanicUnit } from "$lib/mechanics/presentation";
  import type { MechanicViewMode } from "$lib/mechanics/workspace";
  import { analyzeFactoryClusters } from "$lib/runtime/client";
  import { factorioCapability } from "$lib/runtime/games.svelte";
  import { runtime } from "$lib/runtime/store.svelte";
  import type {
    CatalogKind,
    FactoryClusterMember,
    FactoryClusterReport,
    MechanicEntry,
  } from "$lib/runtime/types";
  import HoverIcon from "./HoverIcon.svelte";
  import { iconTypeForKind } from "./icon-types";

  let {
    projectId,
    factoryId,
    provider = $bindable<string | null>(null),
    solveKey = "",
    mechanics = [],
    activeZone = null,
    currentView = "list",
    onSelectZone,
    onRevealMechanic,
    onRevealInList,
    onRevealInNetwork,
    onZoneCountChange,
  }: {
    projectId: number | null;
    factoryId: number | null;
    provider?: string | null;
    solveKey?: string;
    mechanics?: readonly MechanicEntry[];
    activeZone?: ActiveClusterZone | null;
    currentView?: MechanicViewMode;
    onSelectZone?: (zone: ActiveClusterZone | null) => void;
    onRevealMechanic?: (mechanicId: number) => void;
    onRevealInList?: (mechanicId: number) => void;
    onRevealInNetwork?: (mechanicId: number) => void;
    onZoneCountChange?: (count: number | null) => void;
  } = $props();

  let report = $state<FactoryClusterReport | null>(null);
  let loading = $state(false);
  let error = $state<string | null>(null);
  let expandedZones = $state<Record<string, boolean>>({});
  let reloadTick = $state(0);
  const service = $derived(factorioCapability("network"));
  const algorithms = $derived(service && !service.unavailable ? service.providers : []);
  const selected = $derived(algorithms.find((p) => p.id === (provider ?? service?.default_provider)));

  function chooseProvider(id: string) {
    onSelectZone?.(null);
    expandedZones = {};
    provider = id;
  }

  const localize = (kind: string, name: string) => runtime.localizedName(kind, name);

  const entryById = $derived(new Map(mechanics.map((entry) => [entry.id, entry] as const)));

  $effect(() => {
    const pid = projectId;
    const fid = factoryId;
    const algorithm = selected?.id;
    void solveKey;
    void runtime.flowRevision;
    void reloadTick;

    report = null;
    error = null;
    onZoneCountChange?.(null);
    if (pid == null || fid == null || !algorithm) {
      loading = false;
      return;
    }

    let live = true;
    const expected = untrack(() => runtime.captureEdit(pid));
    loading = true;
    analyzeFactoryClusters(pid, fid, algorithm, expected)
      .then(({ provider: actual, edit_guard: guard, report: res }) => {
        if (!live) return;
        if (actual !== algorithm || guard.project !== pid || guard.session !== expected.session
            || guard.revision !== expected.revision || guard.context_generation !== expected.context_generation) {
          throw new Error("分区结果与当前请求不符，请重试分析");
        }
        report = res;
        loading = false;
        onZoneCountChange?.(res.zones.length);
        // 首次加载或切换工厂后默认展开第一个功能区，方便立刻浏览。
        untrack(() => {
          const next: Record<string, boolean> = {};
          res.zones.forEach((zone, index) => {
            const key = `zone:${index}:${zone.name}`;
            if (key in expandedZones) next[key] = expandedZones[key];
            else next[key] = index === 0;
          });
          if ("unassigned" in expandedZones) {
            next["unassigned"] = expandedZones["unassigned"];
          } else {
            next["unassigned"] = res.zones.length === 0;
          }
          expandedZones = next;
        });
      })
      .catch((err) => {
        if (!live) return;
        report = null;
        loading = false;
        error = err instanceof Error ? err.message : String(err);
        onZoneCountChange?.(null);
      });
    return () => { live = false; };
  });

  function toggleZoneExpanded(key: string) {
    expandedZones = { ...expandedZones, [key]: !expandedZones[key] };
  }

  function zoneDisplay(name: string) {
    const info = parseClusterKey(name, localize);
    const fullLabel = info.quality
      ? `${info.label}（${localize("quality", info.quality)}）`
      : info.label;
    return { ...info, fullLabel };
  }

  function memberDisplay(member: FactoryClusterMember) {
    const entry = entryById.get(member.mechanic);
    if (entry) {
      const ref = mechanicPrototype(entry.mechanic);
      const primary = mechanicPrimary(entry.mechanic);
      const label = ref.name ? localize(ref.kind, ref.name) : parseClusterKey(member.name, localize).label;
      const quality = primary.quality && primary.quality !== "normal" ? primary.quality : null;
      const machineId = entry.mechanic.machine?.id;
      const machineKind =
        entry.mechanic.type === "mining"
          ? "mining-machine"
          : entry.mechanic.type === "tile-extract"
            ? "entity"
            : "machine";
      const machineLabel = machineId ? localize(machineKind, machineId) : "";
      return {
        label,
        quality,
        iconType: iconTypeForKind(ref.kind),
        iconName: ref.name,
        detailKind: ref.kind as CatalogKind,
        machineLabel,
        unit: mechanicUnit(entry.mechanic.type),
      };
    }
    const parsed = parseClusterKey(member.name, localize);
    return {
      label: parsed.label,
      quality: parsed.quality,
      iconType: parsed.iconType,
      iconName: parsed.iconName,
      detailKind: parsed.detailKind,
      machineLabel: parsed.prefixTag ?? "",
      unit: "台",
    };
  }

  function toggleFocusZone(
    key: string,
    label: string,
    mechanicIds: number[],
    isUnassigned = false,
  ) {
    if (!onSelectZone) return;
    if (activeZone?.key === key) {
      onSelectZone(null);
    } else {
      onSelectZone({ key, label, mechanicIds, isUnassigned });
    }
  }

  function handleMemberLocate(mechanicId: number) {
    if (onRevealMechanic) {
      onRevealMechanic(mechanicId);
    } else if (currentView === "network") {
      onRevealInNetwork?.(mechanicId);
    } else {
      onRevealInList?.(mechanicId);
    }
  }
</script>

{#snippet memberList(members: readonly FactoryClusterMember[])}
  <div class="cluster-members">
    {#each members as member (`${member.mechanic}:${member.share ?? 1}`)}
      {@const info = memberDisplay(member)}
      {@const isSplit = member.share != null && Number.isFinite(member.share) && member.share < 0.9999}
      {@const sharePct = isSplit ? Math.round((member.share ?? 1) * 100) : 100}
      <div class="cluster-member-row">
        <button
          type="button"
          class="member-main"
          title={`点击在当前${currentView === "network" ? "网络" : "列表"}视图中定位「${info.label}」`}
          onclick={() => handleMemberLocate(member.mechanic)}
        >
          {#if info.iconName}
            <HoverIcon
              type={info.iconType}
              name={info.iconName}
              detailKind={info.detailKind}
              quality={info.quality ?? undefined}
              size={20}
            />
          {/if}
          <span class="member-text">
            <span class="member-name-row">
              <span class="member-name">{info.label}</span>
              {#if info.quality}
                <span class="member-tag">{localize("quality", info.quality)}</span>
              {/if}
              {#if isSplit}
                <span
                  class="member-tag split"
                  title={`建议将该机制按 ${compactNumber((member.share ?? 0) * 100)}% 产能复制部署到本功能区`}
                >
                  拆分 {sharePct}%
                </span>
              {/if}
            </span>
            {#if info.machineLabel}
              <span class="member-sub">{info.machineLabel}</span>
            {/if}
          </span>
        </button>
        <span class="member-count mono">
          {member.machines != null ? compactNumber(member.machines) : "—"} {info.unit}
        </span>
        {#if onRevealInList || onRevealInNetwork}
          <span class="member-actions">
            {#if onRevealInList}
              <button
                type="button"
                class="micro-btn"
                title="在列表视图中定位此机制"
                aria-label={`在列表中定位 ${info.label}`}
                onclick={() => onRevealInList(member.mechanic)}
              >表</button>
            {/if}
            {#if onRevealInNetwork}
              <button
                type="button"
                class="micro-btn"
                title="在生产网络中定位此机制"
                aria-label={`在网络中定位 ${info.label}`}
                onclick={() => onRevealInNetwork(member.mechanic)}
              >图</button>
            {/if}
          </span>
        {/if}
      </div>
    {/each}
  </div>
{/snippet}

<section class="cluster-panel" aria-label="工厂聚类分析">
  <label class="cluster-provider">
    分区算法
    <select value={selected?.id ?? ""} onchange={(e) => chooseProvider(e.currentTarget.value)}>
      {#if !selected}<option value="" disabled>请选择算法</option>{/if}
      {#each algorithms as algorithm (algorithm.id)}
        <option value={algorithm.id}>{algorithm.label}</option>
      {/each}
    </select>
  </label>
  {#if selected}
    <p class="cluster-footnote">{selected.description}</p>
  {/if}
  {#if !selected}
    <div class="cluster-state">选择分区算法后开始分析。</div>
  {:else if loading}
    <div class="cluster-state" role="status">正在计算功能分区…</div>
  {:else if error}
    <div class="cluster-error" role="alert">
      <span>{error}</span>
      <button type="button" class="btn cluster-mini-btn" onclick={() => (reloadTick += 1)}>
        重试分析
      </button>
    </div>
  {:else if report}
    <!-- ── 2×2 核心分区指标 ── -->
    <div class="cluster-kpis">
      <div class="kpi-card">
        <span class="eyebrow">功能区</span>
        <strong class="mono">{report.zones.length} 区</strong>
        <span class="kpi-sub">
          {report.unassigned.length > 0 ? `+ ${report.unassigned.length} 公共/边界` : "全部已归区"}
        </span>
      </div>
      <div class="kpi-card">
        <span class="eyebrow">跨区物流</span>
        <strong class="mono">{report.inter_zone_links} 类</strong>
        <span class="kpi-sub mono">
          {compactNumber(report.inter_zone_transport ?? 0)} 带当量
        </span>
      </div>
      <div class="kpi-card">
        <span class="eyebrow">建议拆分</span>
        <strong class="mono">{report.split_mechanics} 机制</strong>
        <span class="kpi-sub">
          取整 +{compactNumber(report.extra_rounded_machines ?? 0)} 台
        </span>
      </div>
      <div class="kpi-card" class:warn-card={report.cyclic_groups > 0}>
        <span class="eyebrow">生产闭环</span>
        <strong class="mono">{report.cyclic_groups} 组</strong>
        <span class="kpi-sub">
          {report.cyclic_groups > 0 ? "存在强连通循环" : "无循环依赖"}
        </span>
      </div>
    </div>

    <div class="cluster-actions">
      {#if activeZone && onSelectZone}
        <div class="active-zone-strip">
          <span class="active-zone-label">
            已聚焦：<strong>{activeZone.label}</strong>
          </span>
          <button
            type="button"
            class="micro-btn"
            onclick={() => onSelectZone(null)}
          >清除聚焦</button>
        </div>
      {/if}
    </div>

    <!-- ── 功能区列表 ── -->
    {#if report.zones.length === 0 && report.unassigned.length === 0}
      <div class="cluster-state">当前工厂暂无可分区的实体生产机制（请确认已设置显式生产目标）。</div>
    {:else}
      <div class="zone-list">
        {#each report.zones as zone, idx (`zone:${zone.name}:${idx}`)}
          {@const zoneKey = `zone:${idx}:${zone.name}`}
          {@const display = zoneDisplay(zone.name)}
          {@const stats = summarizeClusterMembers(zone.members)}
          {@const open = !!expandedZones[zoneKey]}
          {@const focused = activeZone?.key === zoneKey}
          <article class="zone-card" class:focused>
            <div class="zone-head">
              <button
                type="button"
                class="zone-toggle"
                aria-expanded={open}
                onclick={() => toggleZoneExpanded(zoneKey)}
              >
                <span class="chev" aria-hidden="true">{open ? "▾" : "▸"}</span>
                <HoverIcon
                  type={display.iconType}
                  name={display.iconName}
                  detailKind={display.detailKind}
                  quality={display.quality ?? undefined}
                  size={20}
                />
                <span class="zone-title-wrap">
                  <span class="zone-title" title={display.fullLabel}>{display.fullLabel}</span>
                  <span class="zone-meta mono">
                    {stats.memberCount} 机制{#if stats.totalMachines > 0} · {compactNumber(stats.totalMachines)} 台{/if}{#if stats.splitCount > 0} · {stats.splitCount} 拆分{/if}
                  </span>
                </span>
              </button>
              {#if onSelectZone && stats.mechanicIds.length > 0}
                <button
                  type="button"
                  class="zone-focus-btn"
                  class:active={focused}
                  aria-pressed={focused}
                  title={focused
                    ? "取消聚焦此功能区"
                    : currentView === "network"
                      ? "在生产网络中高亮并居中此功能区"
                      : "仅在列表中显示此功能区的机制"}
                  onclick={() => toggleFocusZone(zoneKey, display.fullLabel, stats.mechanicIds)}
                >
                  {focused ? "已聚焦" : "聚焦"}
                </button>
              {/if}
            </div>
            {#if open}
              {@render memberList(zone.members)}
            {/if}
          </article>
        {/each}

        {#if report.unassigned.length > 0}
          {@const stats = summarizeClusterMembers(report.unassigned)}
          {@const open = !!expandedZones["unassigned"]}
          {@const focused = activeZone?.key === "unassigned"}
          <article class="zone-card unassigned-card" class:focused>
            <div class="zone-head">
              <button
                type="button"
                class="zone-toggle"
                aria-expanded={open}
                onclick={() => toggleZoneExpanded("unassigned")}
              >
                <span class="chev" aria-hidden="true">{open ? "▾" : "▸"}</span>
                <span class="zone-title-wrap">
                  <span class="zone-title">公共设施与边界机制</span>
                  <span class="zone-meta mono">
                    {stats.memberCount} 机制{#if stats.totalMachines > 0} · {compactNumber(stats.totalMachines)} 台{/if} · 共享/边界
                  </span>
                </span>
              </button>
              {#if onSelectZone && stats.mechanicIds.length > 0}
                <button
                  type="button"
                  class="zone-focus-btn"
                  class:active={focused}
                  aria-pressed={focused}
                  title={focused ? "取消聚焦" : "聚焦公共设施与边界机制"}
                  onclick={() =>
                    toggleFocusZone("unassigned", "公共设施与边界机制", stats.mechanicIds, true)}
                >
                  {focused ? "已聚焦" : "聚焦"}
                </button>
              {/if}
            </div>
            {#if open}
              {@render memberList(report.unassigned)}
            {/if}
          </article>
        {/if}
      </div>
    {/if}

  {:else}
    <div class="cluster-state">求解当前工厂后可查看功能分区建议。</div>
  {/if}
</section>

<style>
  .cluster-panel {
    display: grid;
    gap: 10px;
    min-width: 0;
  }

  .cluster-provider {
    display: grid;
    grid-template-columns: auto minmax(0, 1fr);
    align-items: center;
    gap: 8px;
    font-size: 12px;
  }

  .cluster-provider select { min-width: 0; }

  .cluster-state {
    padding: 16px 10px;
    text-align: center;
    color: var(--muted);
    background: var(--panel-elev);
    border: 1px dashed var(--line);
    border-radius: var(--radius-sm);
    font-size: 11px;
    line-height: 1.5;
  }

  .cluster-error {
    display: grid;
    gap: 8px;
    justify-items: start;
    padding: 10px 12px;
    color: var(--danger);
    background: var(--danger-dim);
    border: 1px solid var(--danger-line);
    border-radius: var(--radius-sm);
    font-size: 11px;
    line-height: 1.45;
    overflow-wrap: anywhere;
  }

  .cluster-mini-btn {
    min-height: 24px;
    padding: 0 8px;
    font-size: 10.5px;
  }

  .cluster-kpis {
    display: grid;
    grid-template-columns: repeat(2, minmax(0, 1fr));
    gap: 6px;
  }

  .kpi-card {
    display: grid;
    gap: 2px;
    padding: 7px 9px;
    background: var(--panel-elev);
    border: 1px solid var(--line);
    border-radius: var(--radius-sm);
    min-width: 0;
  }

  .kpi-card.warn-card {
    border-color: var(--warn-line);
    background: color-mix(in srgb, var(--warn-dim) 55%, var(--panel-elev));
  }

  .kpi-card strong {
    font-size: 13px;
    font-weight: 700;
    line-height: 1.25;
    color: var(--text);
  }

  .kpi-card.warn-card strong {
    color: var(--warn);
  }

  .kpi-sub {
    color: var(--muted);
    font-size: 9.5px;
    line-height: 1.3;
    overflow: hidden;
    text-overflow: ellipsis;
    white-space: nowrap;
  }

  .cluster-actions {
    display: grid;
    gap: 6px;
  }

  .active-zone-strip {
    display: flex;
    align-items: center;
    justify-content: space-between;
    gap: 6px;
    padding: 5px 8px;
    background: var(--accent-dim);
    border: 1px solid var(--accent-line);
    border-radius: var(--radius-sm);
    font-size: 10.5px;
    color: var(--text);
  }

  .active-zone-label {
    min-width: 0;
    overflow: hidden;
    text-overflow: ellipsis;
    white-space: nowrap;
  }

  .zone-list {
    display: grid;
    gap: 6px;
  }

  .zone-card {
    background: var(--panel-elev);
    border: 1px solid var(--line);
    border-radius: var(--radius-sm);
    overflow: hidden;
    transition: border-color var(--transition-fast);
  }

  .zone-card:hover {
    border-color: var(--line-strong);
  }

  .zone-card.focused {
    border-color: var(--accent-line);
    box-shadow: inset 2px 0 0 var(--accent);
  }

  .unassigned-card {
    border-style: dashed;
  }

  .zone-head {
    display: flex;
    align-items: center;
    gap: 4px;
    padding: 4px 6px;
    background: color-mix(in srgb, var(--card) 55%, var(--panel-elev));
  }

  .zone-toggle {
    flex: 1 1 auto;
    min-width: 0;
    display: flex;
    align-items: center;
    gap: 6px;
    padding: 3px 2px;
    border: 0;
    background: transparent;
    color: var(--text);
    font: inherit;
    text-align: left;
    cursor: pointer;
  }

  .chev {
    width: 10px;
    flex: 0 0 auto;
    color: var(--faint);
    font-size: 9px;
    text-align: center;
  }

  .zone-toggle:hover .chev {
    color: var(--text);
  }

  .zone-title-wrap {
    flex: 1 1 auto;
    min-width: 0;
    display: grid;
    gap: 1px;
  }

  .zone-title {
    font-size: 11px;
    font-weight: 650;
    color: var(--text);
    overflow: hidden;
    text-overflow: ellipsis;
    white-space: nowrap;
  }

  .zone-meta {
    font-size: 9.5px;
    color: var(--muted);
    overflow: hidden;
    text-overflow: ellipsis;
    white-space: nowrap;
  }

  .zone-focus-btn {
    flex: 0 0 auto;
    min-height: 22px;
    padding: 0 7px;
    color: var(--muted);
    background: var(--panel);
    border: 1px solid var(--line);
    border-radius: var(--radius-sm);
    font-size: 10px;
    font-weight: 600;
    white-space: nowrap;
    cursor: pointer;
    transition:
      color var(--transition-fast),
      background var(--transition-fast),
      border-color var(--transition-fast);
  }

  .zone-focus-btn:hover {
    color: var(--text);
    background: var(--card-hover);
    border-color: var(--line-strong);
  }

  .zone-focus-btn.active {
    color: var(--accent-ink);
    background: var(--accent);
    border-color: var(--accent);
  }

  .cluster-members {
    display: grid;
    gap: 1px;
    padding: 4px;
    border-top: 1px solid var(--line);
    background: var(--panel);
  }

  .cluster-member-row {
    display: flex;
    align-items: center;
    gap: 5px;
    min-width: 0;
    padding: 3px 4px;
    border-radius: var(--radius-sm);
    transition: background-color var(--transition-fast);
  }

  .cluster-member-row:hover {
    background: var(--card-hover);
  }

  .member-main {
    flex: 1 1 auto;
    min-width: 0;
    display: flex;
    align-items: center;
    gap: 6px;
    padding: 0;
    border: 0;
    background: transparent;
    color: inherit;
    font: inherit;
    text-align: left;
    cursor: pointer;
  }

  .member-text {
    flex: 1 1 auto;
    min-width: 0;
    display: grid;
    gap: 1px;
  }

  .member-name-row {
    display: flex;
    align-items: center;
    gap: 4px;
    min-width: 0;
  }

  .member-name {
    font-size: 11px;
    font-weight: 550;
    color: var(--text);
    overflow: hidden;
    text-overflow: ellipsis;
    white-space: nowrap;
  }

  .member-sub {
    font-size: 9.5px;
    color: var(--faint);
    overflow: hidden;
    text-overflow: ellipsis;
    white-space: nowrap;
  }

  .member-tag {
    flex: 0 0 auto;
    padding: 0 4px;
    border-radius: 3px;
    background: var(--panel-elev);
    border: 1px solid var(--line);
    color: var(--muted);
    font-size: 9px;
    font-weight: 600;
    line-height: 1.45;
    white-space: nowrap;
  }

  .member-tag.split {
    color: var(--warn);
    background: var(--warn-dim);
    border-color: var(--warn-line);
  }

  .member-count {
    flex: 0 0 auto;
    font-size: 10.5px;
    font-weight: 600;
    color: var(--text);
    white-space: nowrap;
  }

  .member-actions {
    display: inline-flex;
    align-items: center;
    gap: 2px;
    flex: 0 0 auto;
  }

  .micro-btn {
    min-height: 19px;
    padding: 0 5px;
    color: var(--muted);
    background: transparent;
    border: 1px solid var(--line);
    border-radius: 3px;
    font-size: 9.5px;
    line-height: 1.2;
    white-space: nowrap;
    cursor: pointer;
    transition:
      color var(--transition-fast),
      background-color var(--transition-fast),
      border-color var(--transition-fast);
  }

  .micro-btn:hover {
    color: var(--text);
    background: var(--panel-elev);
    border-color: var(--line-strong);
  }

  .cluster-footnote {
    margin: 2px 0 0;
    color: var(--faint);
    font-size: 10px;
    line-height: 1.45;
  }
</style>
