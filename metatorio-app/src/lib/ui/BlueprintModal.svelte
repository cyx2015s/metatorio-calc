<script lang="ts">
  import { describeLayoutComparison } from "$lib/cluster";
  import { compactNumber } from "$lib/format";
  import { runtime } from "$lib/runtime/store.svelte";
  import type {
    BlueprintExportResult,
    BlueprintGenerateOptions,
    BlueprintLogisticsCatalog,
    BlueprintPortFlow,
    BlueprintResourceRef,
    TimeScale,
  } from "$lib/runtime/types";
  import BlueprintLines from "./BlueprintLines.svelte";
  import HoverIcon from "./HoverIcon.svelte";
  import Icon from "./Icon.svelte";
  import { createBackdropClose } from "./modal-backdrop";

  let {
    open = $bindable(false),
    projectId,
    factoryId,
    factoryName = "",
    timeScale = "seconds",
    solveKey = "",
    presetClusterLayout = null,
    presetSeq = 0,
  }: {
    open: boolean;
    projectId: number | null;
    factoryId: number | null;
    factoryName?: string;
    timeScale?: TimeScale;
    solveKey?: string;
    presetClusterLayout?: boolean | null;
    presetSeq?: number;
  } = $props();

  type ModalTab = "overview" | "ports" | "verify";

  let catalog = $state<BlueprintLogisticsCatalog | null>(null);
  let catalogLoading = $state(false);
  let catalogError = $state<string | null>(null);

  let generating = $state(false);
  let genError = $state<string | null>(null);
  let result = $state<BlueprintExportResult | null>(null);
  let activeTab = $state<ModalTab>("overview");
  let advancedOpen = $state(false);
  let copied = $state(false);
  let copyTimer: ReturnType<typeof setTimeout> | undefined;

  // 可配置选项（与 BlueprintGenerateOptions 对应）
  let beltName = $state<string>("auto");
  let undergroundName = $state("auto");
  let splitterName = $state("auto");
  let stackSize = $state<number>(1);
  let poleName = $state<string>("auto");
  let inserterName = $state<string>("auto");
  let longInserterName = $state<string>("auto");
  let outputInserterName = $state<string>("auto");
  let doubleRowThreshold = $state<number>(2);
  let maxBundleLanesText = $state<string>("");
  let keepBusStraight = $state<boolean>(false);
  let singleBus = $state(false);
  let paceRecovery = $state(true);
  let clusterLayout = $state(false);
  let includePortLabels = $state<boolean>(true);
  let includeSandboxIo = $state<boolean>(false);

  let lastGeneratedSignature = $state<string | null>(null);
  let lastScopeKey = "";
  let lastPresetSeq = 0;
  let prevOpen = false;
  let loadSeq = 0;
  let generateSeq = 0;

  const bpBackdrop = createBackdropClose(() => {
    open = false;
  });

  function currentOptionsSignature(): string {
    return JSON.stringify({
      clusterLayout,
      beltName,
      undergroundName,
      splitterName,
      stackSize,
      poleName,
      inserterName,
      longInserterName,
      outputInserterName,
      doubleRowThreshold,
      maxBundleLanesText: maxBundleLanesText.trim(),
      keepBusStraight,
      singleBus: singleBus || keepBusStraight,
      paceRecovery,
      includePortLabels,
      includeSandboxIo,
      solveKey,
    });
  }

  const isDirty = $derived(
    result !== null && lastGeneratedSignature !== null && currentOptionsSignature() !== lastGeneratedSignature,
  );

  const maxStackLimit = $derived(Math.max(1, catalog?.max_achievable_belt_stack_size ?? 4));
  const techMaxStack = $derived(Math.max(1, catalog?.tech_max_belt_stack_size ?? 1));

  const selectedBeltOption = $derived.by(() => {
    const cat = catalog;
    if (!cat || cat.belts.length === 0) return null;
    if (beltName !== "auto") {
      return cat.belts.find((b) => b.belt_name === beltName) ?? cat.belts[0];
    }
    return (
      (cat.default_belt_name
        ? cat.belts.find((b) => b.belt_name === cat.default_belt_name)
        : null) ?? cat.belts[0]
    );
  });

  const selectedUnderground = $derived(catalog?.undergrounds.find(
    (p) => p.name === (undergroundName === "auto" ? selectedBeltOption?.underground_name : undergroundName),
  ));
  const selectedSplitter = $derived(catalog?.splitters.find(
    (p) => p.name === (splitterName === "auto" ? selectedBeltOption?.splitter_name : splitterName),
  ));

  const selectedPoleOption = $derived.by(() => {
    const cat = catalog;
    if (!cat || cat.poles.length === 0) return null;
    if (poleName !== "auto") {
      return cat.poles.find((p) => p.name === poleName) ?? cat.poles[0];
    }
    return cat.poles.find((p) => p.name === cat.default_pole_name) ?? cat.poles[0];
  });

  const recommendedBundleLanes = $derived.by(() => {
    if (!selectedBeltOption || !selectedPoleOption) {
      return catalog?.default_max_bundle_lanes ?? 6;
    }
    const gap = Math.max(2, selectedUnderground?.max_underground_gap ?? selectedBeltOption.max_underground_gap);
    const wireCap = Math.max(2, selectedPoleOption.wire_bundle_cap);
    return Math.min(gap, wireCap);
  });

  const effectivePreviewBeltRate = $derived.by(() => {
    if (!selectedBeltOption || selectedBeltOption.base_items_per_sec == null) return null;
    const armLimit = outputInserterName === "none" ? 1
      : (catalog?.inserters.find((i) => i.name === outputInserterName && i.reach === 1)?.max_belt_stack_size ?? maxStackLimit);
    const effStack = Math.min(Math.max(1, Math.round(stackSize || 1)), maxStackLimit, armLimit);
    return Math.min(
      selectedBeltOption.base_items_per_sec,
      selectedUnderground?.base_items_per_sec ?? Infinity,
      selectedSplitter?.base_items_per_sec ?? Infinity,
    ) * effStack;
  });

  const reach1Inserters = $derived(
    (catalog?.inserters ?? []).filter((i) => i.reach === 1),
  );
  const reach2Inserters = $derived(
    (catalog?.inserters ?? []).filter((i) => i.reach === 2),
  );

  const advancedCustomizedCount = $derived.by(() => {
    let count = 0;
    if (undergroundName !== "auto") count += 1;
    if (splitterName !== "auto") count += 1;
    if (inserterName !== "auto") count += 1;
    if (longInserterName !== "auto") count += 1;
    if (outputInserterName !== "auto") count += 1;
    if (doubleRowThreshold !== (catalog?.default_double_row_threshold ?? 2)) count += 1;
    if (maxBundleLanesText.trim() !== "") count += 1;
    return count;
  });

  function sanitizeOptionsWithCatalog(cat: BlueprintLogisticsCatalog) {
    if (beltName !== "auto" && !cat.belts.some((b) => b.belt_name === beltName)) {
      beltName = "auto";
    }
    if (undergroundName !== "auto" && !cat.undergrounds.some((p) => p.name === undergroundName)) {
      undergroundName = "auto";
    }
    if (splitterName !== "auto" && !cat.splitters.some((p) => p.name === splitterName)) {
      splitterName = "auto";
    }
    if (poleName !== "auto" && !cat.poles.some((p) => p.name === poleName)) {
      poleName = "auto";
    }
    if (
      inserterName !== "auto" &&
      !cat.inserters.some((i) => i.reach === 1 && i.name === inserterName)
    ) {
      inserterName = "auto";
    }
    if (
      longInserterName !== "auto" &&
      !cat.inserters.some((i) => i.reach === 2 && i.name === longInserterName)
    ) {
      longInserterName = "auto";
    }
    if (
      outputInserterName !== "auto" &&
      outputInserterName !== "none" &&
      !cat.inserters.some((i) => i.reach === 1 && i.name === outputInserterName)
    ) {
      outputInserterName = "auto";
    }
    if (!Number.isFinite(stackSize) || stackSize < 1) {
      stackSize = 1;
    } else if (stackSize > cat.max_achievable_belt_stack_size) {
      stackSize = Math.max(1, cat.max_achievable_belt_stack_size);
    }
  }

  function buildGenerateOptions(): BlueprintGenerateOptions {
    const parsedBundle = Number(maxBundleLanesText.trim());
    const maxBundleLanes =
      maxBundleLanesText.trim() !== "" && Number.isFinite(parsedBundle) && parsedBundle >= 2
        ? Math.round(parsedBundle)
        : null;
    const cleanStack = Math.max(1, Math.round(Number(stackSize) || 1));
    const cleanDoubleRow = Math.max(2, Math.round(Number(doubleRowThreshold) || 2));

    return {
      cluster_layout: clusterLayout,
      belt_name: beltName === "auto" ? null : beltName,
      underground_name: undergroundName === "auto" ? null : undergroundName,
      splitter_name: splitterName === "auto" ? null : splitterName,
      stack_size: cleanStack,
      pole_name: poleName === "auto" ? null : poleName,
      inserter_name: inserterName === "auto" ? null : inserterName,
      long_inserter_name: longInserterName === "auto" ? null : longInserterName,
      output_inserter_name: outputInserterName === "auto" ? null : outputInserterName,
      double_row_threshold: cleanDoubleRow,
      max_bundle_lanes: maxBundleLanes,
      keep_bus_straight: keepBusStraight,
      single_bus: singleBus || keepBusStraight,
      pace_recovery: paceRecovery,
      include_port_labels: includePortLabels,
      include_sandbox_io: includeSandboxIo,
    };
  }

  function resetAdvancedOptions() {
    undergroundName = "auto";
    splitterName = "auto";
    inserterName = "auto";
    longInserterName = "auto";
    outputInserterName = "auto";
    doubleRowThreshold = catalog?.default_double_row_threshold ?? 2;
    maxBundleLanesText = "";
  }

  async function loadCatalogAndGenerate() {
    const seq = ++loadSeq;
    catalogLoading = true;
    catalogError = null;
    try {
      const cat = await runtime.getSelectedFactoryBlueprintCatalog();
      if (seq !== loadSeq || !open) return;
      catalog = cat;
      sanitizeOptionsWithCatalog(cat);
    } catch (e) {
      if (seq !== loadSeq || !open) return;
      catalogError = e instanceof Error ? e.message : String(e);
    } finally {
      if (seq === loadSeq) {
        catalogLoading = false;
      }
    }
    if (seq !== loadSeq || !open) return;
    await runGenerate();
  }

  async function runGenerate() {
    const seq = ++generateSeq;
    generating = true;
    genError = null;
    copied = false;
    const sig = currentOptionsSignature();
    try {
      const res = await runtime.generateSelectedFactoryBlueprint(buildGenerateOptions());
      if (seq !== generateSeq || !open) return;
      result = res;
      lastGeneratedSignature = sig;
    } catch (e) {
      if (seq !== generateSeq || !open) return;
      result = null;
      genError = e instanceof Error ? e.message : String(e);
    } finally {
      if (seq === generateSeq) generating = false;
    }
  }

  async function copyBlueprintString() {
    if (!result) return;
    try {
      await navigator.clipboard.writeText(result.blueprint_string);
      copied = true;
      clearTimeout(copyTimer);
      copyTimer = setTimeout(() => {
        copied = false;
      }, 2200);
    } catch {
      copied = false;
    }
  }

  $effect(() => {
    const scopeKey = `${projectId ?? ""}:${factoryId ?? ""}:${solveKey}`;
    const scopeChanged = scopeKey !== lastScopeKey;
    const presetChanged = presetSeq !== lastPresetSeq && presetClusterLayout !== null;
    if (presetChanged) {
      lastPresetSeq = presetSeq;
      clusterLayout = presetClusterLayout;
    }
    if (scopeChanged) {
      lastScopeKey = scopeKey;
      ++loadSeq;
      ++generateSeq;
      generating = false;
      result = null;
      genError = null;
      lastGeneratedSignature = null;
      activeTab = "overview";
    }
    if (open && (!prevOpen || scopeChanged || presetChanged)) {
      copied = false;
      void loadCatalogAndGenerate();
    }
    prevOpen = open;
  });

  function resourceLabel(res: BlueprintResourceRef): string {
    if (res.kind === "fluid") {
      return runtime.localizedName("fluid", res.name);
    }
    const base = runtime.localizedName("item", res.name);
    if (res.quality && res.quality !== "normal") {
      return `${base}（${runtime.localizedName("quality", res.quality)}）`;
    }
    return base;
  }

  function portRateText(entry: BlueprintPortFlow): string {
    if (entry.rate === 0) return "按需溢流";
    const rate = Math.abs(entry.rate ?? 0);
    const factor = timeScale === "hours" ? 3600 : timeScale === "minutes" ? 60 : 1;
    const unit = timeScale === "hours" ? "/h" : timeScale === "minutes" ? "/min" : "/s";
    return `${compactNumber(rate * factor)}${unit}`;
  }

  function terrainKindLabel(kind: string): string {
    return (
      {
        mining: "采矿",
        plant: "种植",
        "tile-extract": "地表抽取",
        "tile-dispose": "地表倾倒",
        solar: "太阳能",
        generator: "发电机",
        boiler: "锅炉",
        reactor: "核反应堆",
        "fusion-reactor": "聚变堆",
        "fusion-generator": "聚变发电",
        "item-launch": "火箭发射",
        spoil: "变质",
        "virtual-science": "虚拟科研",
      }[kind] ?? kind
    );
  }

  const totalPortItems = $derived.by(() => {
    if (!result) return 0;
    const p = result.ports;
    return (
      p.external_items.length +
      p.external_fluids.length +
      p.target_outputs.length +
      p.overflow_items.length +
      p.overflow_fluids.length +
      p.terrain_demand_items.length +
      p.terrain_demand_fluids.length +
      result.converted_terrain_mechanics.length
    );
  });

  const verificationIssueCount = $derived.by(() => {
    if (!result) return 0;
    const v = result.verification;
    return (
      v.tile_collisions.length +
      v.unpowered_entities.length +
      v.invalid_wires.length +
      v.invalid_inserters.length +
      v.unpaired_undergrounds.length +
      v.item_transport_errors.length +
      v.fluid_transport_errors.length +
      v.uncovered_beacons.length +
      v.beacon_count_mismatches.length +
      (v.pipeline_extent_exceeded ? 1 : 0) +
      (v.roundtrip_ok ? 0 : 1) +
      (v.power_grid_components > 1 ? 1 : 0)
    );
  });

  const diagBadgeCount = $derived(
    (result?.warnings.length ?? 0) + verificationIssueCount,
  );

  const comparisonView = $derived(
    result?.layout_comparison ? describeLayoutComparison(result.layout_comparison) : null,
  );
</script>

{#snippet portFlowList(title: string, badge: string, rows: BlueprintPortFlow[])}
  {#if rows.length > 0}
    <div class="bp-port-group">
      <div class="bp-subhead">
        <span>{title}</span>
        <span class="chip muted">{badge} · {rows.length}</span>
      </div>
      <div class="bp-port-rows">
        {#each rows as entry, idx (`${entry.resource.kind}:${entry.resource.name}:${entry.resource.quality ?? ""}:${idx}`)}
          <div class="bp-port-row">
            <HoverIcon
              type={entry.resource.kind}
              name={entry.resource.name}
              detailKind={entry.resource.kind}
              quality={entry.resource.quality ?? undefined}
              flowRate={entry.rate ?? undefined}
              rateBasis="solution"
              size={20}
            />
            <span class="bp-port-name" title={entry.resource.name}>
              {resourceLabel(entry.resource)}
              {#if entry.temperature}
                {@const [lo, hi] = entry.temperature}
                <span class="muted">{lo === hi ? lo : `${lo}–${hi}`} °C</span>
              {/if}
            </span>
            <span class="bp-port-rate mono">{portRateText(entry)}</span>
          </div>
        {/each}
      </div>
    </div>
  {/if}
{/snippet}

{#snippet verificationGroup(title: string, items: string[])}
  {#if items.length > 0}
    <details class="bp-diag-details" open>
      <summary>
        <span>{title}</span>
        <span class="chip danger">{items.length}</span>
      </summary>
      <ul class="bp-diag-list mono">
        {#each items as item, idx (`${title}:${idx}`)}
          <li>{item}</li>
        {/each}
      </ul>
    </details>
  {/if}
{/snippet}

{#if open}
  <div class="backdrop" role="button" tabindex="0" {...bpBackdrop}>
    <div
      class="modal bp-modal"
      role="dialog"
      aria-modal="true"
      aria-label="Factorio 2.1 工厂蓝图"
    >
      <header class="modal-head">
        <div class="modal-heading">
          <span class="eyebrow">BLUEPRINT EXPORT · FACTORIO 2.1</span>
          <div class="bp-title-row">
            <strong>{result?.label || factoryName || "工厂蓝图"}</strong>
            {#if result}
              <span
                class="chip"
                class:ok={result.verification_passed}
                class:warn={!result.verification_passed}
              >
                <span class="status-dot"></span>
                {result.verification_passed ? "静态校验通过" : `存在 ${verificationIssueCount} 项异常`}
              </span>
            {/if}
          </div>
        </div>
        <button
          type="button"
          class="icon-btn"
          title="关闭蓝图导出"
          aria-label="关闭蓝图导出"
          onclick={() => (open = false)}
        >×</button>
      </header>

      <div class="bp-body">
        <!-- ── 参数配置区 ── -->
        <section class="bp-config-card">
          <div class="bp-strategy-section">
            <div class="bp-strategy-head">
              <span class="eyebrow">布局策略</span>
              <span class="bp-strategy-hint">切换策略后点击「立即更新」或「重新生成」生效</span>
            </div>
            <div class="bp-strategy-grid" role="radiogroup" aria-label="布局策略">
              <button
                type="button"
                class="bp-strategy-card"
                class:active={!clusterLayout}
                role="radio"
                aria-checked={!clusterLayout}
                onclick={() => (clusterLayout = false)}
                onkeydown={(e) => {
                  if (e.key === "ArrowRight" || e.key === "ArrowDown") {
                    e.preventDefault();
                    clusterLayout = true;
                  }
                }}
              >
                <span class="bp-strategy-top">
                  <span class="bp-radio-dot" aria-hidden="true"></span>
                  <strong>自适应布局</strong>
                  <span class="bp-strategy-tag">默认</span>
                </span>
                <span class="bp-strategy-desc">
                  {#if singleBus || keepBusStraight}
                    已限定单条总线，跳过紧排和分区方案。
                  {:else}
                    比较分区、总线和无总线紧排。适用的产线可从机器四边进出料和直插，支持外部流体输入。紧排按最少进出带数优化占地。
                  {/if}
                </span>
              </button>
              <button
                type="button"
                class="bp-strategy-card"
                class:active={clusterLayout}
                role="radio"
                aria-checked={clusterLayout}
                onclick={() => (clusterLayout = true)}
                onkeydown={(e) => {
                  if (e.key === "ArrowLeft" || e.key === "ArrowUp") {
                    e.preventDefault();
                    clusterLayout = false;
                  }
                }}
              >
                <span class="bp-strategy-top">
                  <span class="bp-radio-dot" aria-hidden="true"></span>
                  <strong>聚类优化主总线</strong>
                  <span class="bp-strategy-tag">自动择优</span>
                </span>
                <span class="bp-strategy-desc">按功能区尝试重排分支，先检查运输连接和分流风险，再比较占地与管网跨度。</span>
              </button>
            </div>
          </div>

          <div class="bp-config-grid">
            <div class="field">
              <label for="bp-belt">传送带</label>
              <div class="bp-select-wrap">
                {#if selectedBeltOption}
                  <Icon type="item" name={selectedBeltOption.belt_name} size={20} />
                {/if}
                <select id="bp-belt" bind:value={beltName} disabled={catalogLoading}>
                  <option value="auto">
                    自动（最高：{catalog?.default_belt_name ? runtime.localizedName("item", catalog.default_belt_name) : "加载中…"}）
                  </option>
                  {#each catalog?.belts ?? [] as belt (belt.belt_name)}
                    <option value={belt.belt_name}>
                      {runtime.localizedName("item", belt.belt_name)} · {compactNumber(belt.base_items_per_sec)}/s
                    </option>
                  {/each}
                </select>
              </div>
            </div>

            <div class="field">
              <label for="bp-stack">
                堆叠层数
                <span class="bp-label-meta">
                  可达 {maxStackLimit} 层{#if techMaxStack !== maxStackLimit}（科技 {techMaxStack}）{/if}
                </span>
              </label>
              <div class="bp-stack-row">
                <input
                  id="bp-stack"
                  type="number"
                  min="1"
                  max={maxStackLimit}
                  step="1"
                  bind:value={stackSize}
                  disabled={catalogLoading}
                />
                {#if effectivePreviewBeltRate !== null}
                  <span class="bp-rate-hint mono" title="按传送带、地下带和分流器中最低的带速乘以实际堆叠层数">
                    = {compactNumber(effectivePreviewBeltRate)}/s
                  </span>
                {/if}
              </div>
            </div>

            <div class="field">
              <label for="bp-pole">电线杆类型</label>
              <div class="bp-select-wrap">
                {#if selectedPoleOption}
                  <Icon type="entity" name={selectedPoleOption.name} size={20} />
                {/if}
                <select id="bp-pole" bind:value={poleName} disabled={catalogLoading}>
                  <option value="auto">
                    自动（推荐：{catalog ? runtime.localizedName("entity", catalog.default_pole_name) : "加载中…"}）
                  </option>
                  {#each catalog?.poles ?? [] as pole (pole.name)}
                    <option value={pole.name}>
                      {runtime.localizedName("entity", pole.name)} · {pole.footprint_w}×{pole.footprint_h} · 供电 {pole.supply_radius ?? "—"} · 线距 {pole.wire_reach ?? "—"}
                    </option>
                  {/each}
                </select>
              </div>
            </div>
          </div>

          <div class="bp-toggles">
            <label class="check" title="各端口的每分钟净流量取整。非零流量至少标 1，按需溢流标 0。">
              <input type="checkbox" bind:checked={includePortLabels} />
              <span>端口常量组合器标注</span>
            </label>
            <label
              class="check"
              title="仅用单条总线并关闭 180° 折返，仍保留段内自由布线与路径优化"
            >
              <input type="checkbox" bind:checked={keepBusStraight} />
              <span>保持主总线笔直</span>
            </label>
            <label
              class="check"
              title="跳过无总线紧排和按目标分区，所有原料从同一条总线接入。仍可自动折返。"
            >
              <input
                type="checkbox"
                checked={singleBus || keepBusStraight}
                disabled={keepBusStraight}
                onchange={(event) => (singleBus = event.currentTarget.checked)}
              />
              <span>仅用单条总线</span>
            </label>
            <label
              class="check"
              title="对有随机回收供料的单目标产线，尝试用两个算术运算器按目标速率放行成品。关闭后可送出全部余量。"
            >
              <input type="checkbox" bind:checked={paceRecovery} />
              <span>回收产线按目标定速</span>
            </label>
            <label
              class="check"
              title="自动生成电力接口、永续箱 + 装卸机 / 堆叠臂输入与销毁口，方便在沙盒模式直接实测"
            >
              <input type="checkbox" bind:checked={includeSandboxIo} />
              <span>附带沙盒测试接口</span>
            </label>
          </div>

          <div class="bp-advanced-wrap">
            <div class="bp-advanced-head">
              <button
                type="button"
                class="bp-advanced-toggle"
                aria-expanded={advancedOpen}
                onclick={() => (advancedOpen = !advancedOpen)}
              >
                <span class="chev">{advancedOpen ? "▾" : "▸"}</span>
                <span>高级物流与布局覆盖</span>
                {#if advancedCustomizedCount > 0}
                  <span class="chip">{advancedCustomizedCount} 项已覆盖</span>
                {/if}
              </button>
              {#if advancedCustomizedCount > 0}
                <button type="button" class="btn ghost bp-mini-btn" onclick={resetAdvancedOptions}>
                  恢复默认
                </button>
              {/if}
            </div>

            {#if advancedOpen}
              <div class="bp-advanced-rows">
                <div class="bp-advanced-pair">
                  <div class="field">
                    <label for="bp-underground">
                      地下传送带
                      {#if selectedUnderground}
                        <span class="bp-label-meta">跨度 {selectedUnderground.max_underground_gap + 1} 格</span>
                      {/if}
                    </label>
                    <select id="bp-underground" bind:value={undergroundName} disabled={catalogLoading}>
                      <option value="auto">
                        自动（{selectedBeltOption ? runtime.localizedName("entity", selectedBeltOption.underground_name) : "随传送带匹配"}）
                      </option>
                      {#each catalog?.undergrounds ?? [] as part (part.name)}
                        <option value={part.name}>
                          {runtime.localizedName("entity", part.name)} · {compactNumber(part.base_items_per_sec)}/s · 跨度 {part.max_underground_gap + 1} 格
                        </option>
                      {/each}
                    </select>
                  </div>
                  <div class="field">
                    <label for="bp-splitter">分流器</label>
                    <select id="bp-splitter" bind:value={splitterName} disabled={catalogLoading}>
                      <option value="auto">
                        自动（{selectedBeltOption ? runtime.localizedName("entity", selectedBeltOption.splitter_name) : "随传送带匹配"}）
                      </option>
                      {#each catalog?.splitters ?? [] as part (part.name)}
                        <option value={part.name}>
                          {runtime.localizedName("entity", part.name)} · {compactNumber(part.base_items_per_sec)}/s
                        </option>
                      {/each}
                    </select>
                  </div>
                </div>
                <div class="bp-advanced-grid">
                  <div class="field">
                    <label for="bp-ins-short">基础短臂（1 格）</label>
                    <select id="bp-ins-short" bind:value={inserterName} disabled={catalogLoading}>
                      <option value="auto">
                        自动（推荐：{catalog ? runtime.localizedName("entity", catalog.default_inserter_name) : "…"}）
                      </option>
                      {#each reach1Inserters as ins (ins.name)}
                        <option value={ins.name}>
                          {runtime.localizedName("entity", ins.name)} · {compactNumber(ins.estimated_items_per_sec)}/s · 手容量 {ins.hand_capacity}
                        </option>
                      {/each}
                    </select>
                  </div>

                  <div class="field">
                    <label for="bp-ins-long">长臂（2 格）</label>
                    <select id="bp-ins-long" bind:value={longInserterName} disabled={catalogLoading}>
                      <option value="auto">
                        自动（推荐：{catalog ? runtime.localizedName("entity", catalog.default_long_inserter_name) : "…"}）
                      </option>
                      {#each reach2Inserters as ins (ins.name)}
                        <option value={ins.name}>
                          {runtime.localizedName("entity", ins.name)} · {compactNumber(ins.estimated_items_per_sec)}/s · 手容量 {ins.hand_capacity}
                        </option>
                      {/each}
                    </select>
                  </div>

                  <div class="field">
                    <label for="bp-ins-stack">堆叠输出专用臂</label>
                    <select id="bp-ins-stack" bind:value={outputInserterName} disabled={catalogLoading}>
                      <option value="auto">
                        自动（{catalog?.default_output_inserter_name
                          ? `堆叠>1 时用 ${runtime.localizedName("entity", catalog.default_output_inserter_name)}`
                          : "按堆叠层数匹配"}）
                      </option>
                      <option value="none">不指定专用输出臂</option>
                      {#each reach1Inserters as ins (ins.name)}
                        <option value={ins.name}>
                          {runtime.localizedName("entity", ins.name)} · 堆叠上限 {ins.max_belt_stack_size} 层 · {compactNumber(ins.estimated_items_per_sec)}/s
                        </option>
                      {/each}
                    </select>
                  </div>
                </div>

                <div class="bp-advanced-pair">
                  <div class="field">
                    <label
                      for="bp-double-row"
                      title="每个分支达到此机器数后允许用双排（默认 2）。若有缺料风险、空间受限或单排占地更小，仍可能用单排。"
                    >双排布局阈值</label>
                    <input
                      id="bp-double-row"
                      type="number"
                      min="2"
                      step="1"
                      bind:value={doubleRowThreshold}
                    />
                  </div>

                  <div class="field">
                    <label
                      for="bp-bundle-lanes"
                      title="控制主总线每束紧密并排的传送带数（束间留 1 格通道用于地下带跨跃与纵向电线杆桥接）"
                    >单束最大车道数</label>
                    <input
                      id="bp-bundle-lanes"
                      type="number"
                      min="2"
                      step="1"
                      placeholder={`自动 (${recommendedBundleLanes})`}
                      bind:value={maxBundleLanesText}
                    />
                  </div>
                </div>
              </div>
            {/if}
          </div>
        </section>

        {#if catalogError}
          <div class="err-box" role="alert">读取物流目录失败：{catalogError}</div>
        {/if}

        {#if genError}
          <div class="err-box" role="alert">{genError}</div>
        {:else if generating && !result}
          <div class="bp-loading-card">
            <span>正在生成工厂蓝图，检查布局、供电和物流连接…</span>
          </div>
        {:else if result}
          {#if isDirty}
            <div class="bp-stale-strip">
              <span>配置参数已变更，当前展示的是上一轮生成结果。</span>
              <button
                type="button"
                class="btn bp-mini-btn"
                disabled={generating}
                onclick={() => void runGenerate()}
              >{generating ? "生成中…" : "立即更新"}</button>
            </div>
          {/if}

          {#if comparisonView}
            <section
              class="bp-comparison-card"
              class:tone-ok={comparisonView.tone === "ok"}
              class:tone-warn={comparisonView.tone === "warn"}
              aria-label="聚类布局对比结果"
            >
              <div class="bp-compare-head">
                <div class="bp-compare-title">
                  <span class="eyebrow">布局对比</span>
                  <strong>{comparisonView.headline}</strong>
                </div>
                <span
                  class="chip"
                  class:ok={comparisonView.tone === "ok"}
                  class:warn={comparisonView.tone === "warn"}
                  class:muted={comparisonView.tone === "muted"}
                >
                  {comparisonView.badge}
                </span>
              </div>

              <div class="bp-compare-metrics" class:has-pipe={comparisonView.showPipeExtent}>
                <div class="bp-compare-cell">
                  <span class="muted">占地面积</span>
                  <span class="bp-compare-val mono">
                    <span>{comparisonView.baselineArea != null ? comparisonView.baselineArea.toLocaleString("zh-CN") : "未生成"}</span>
                    <span class="bp-arrow" aria-hidden="true">→</span>
                    <strong>{comparisonView.candidateArea != null ? comparisonView.candidateArea.toLocaleString("zh-CN") : "未生成"}</strong>
                    <span class="muted">格²</span>
                    {#if comparisonView.areaDeltaPct !== null}
                      <span
                        class="bp-delta"
                        class:better={comparisonView.areaDeltaPct < -0.05}
                        class:worse={comparisonView.areaDeltaPct > 0.05}
                      >
                        {comparisonView.areaDeltaPct > 0 ? "+" : ""}{comparisonView.areaDeltaPct.toFixed(1)}%
                      </span>
                    {/if}
                  </span>
                </div>

                {#if comparisonView.showPipeExtent}
                  <div class="bp-compare-cell">
                    <span class="muted">最大管网跨度</span>
                    <span class="bp-compare-val mono">
                      <span>{comparisonView.baselinePipeExtent}</span>
                      <span class="bp-arrow" aria-hidden="true">→</span>
                      <strong>{comparisonView.candidatePipeExtent}</strong>
                      <span class="muted">格</span>
                      {#if comparisonView.pipeDelta !== null && comparisonView.pipeDelta !== 0}
                        <span
                          class="bp-delta"
                          class:better={comparisonView.pipeDelta < 0}
                          class:worse={comparisonView.pipeDelta > 0}
                        >
                          {comparisonView.pipeDelta > 0 ? "+" : ""}{comparisonView.pipeDelta} 格
                        </span>
                      {/if}
                    </span>
                  </div>
                {/if}
              </div>

              {#if comparisonView.reason}
                <p class="bp-compare-reason">{comparisonView.reason}</p>
              {/if}
            </section>
          {/if}
          <!-- ── 冷启动闭环提醒 ── -->
          {#if result.cold_start_loops.length > 0}
            <div class="bp-alert-warn" role="status">
              <div class="bp-alert-head">
                <strong>检测到 {result.cold_start_loops.length} 组生产自循环（需手动冷启动投料）</strong>
                <span class="muted">先接通外部原料和电力，再按建议向机器一次性投料。启动用量不计入每秒消耗，长距离运输时可能需要补充。</span>
              </div>
              <div class="bp-loop-list">
                {#each result.cold_start_loops as loop, idx (idx)}
                  <div class="bp-loop-item">
                    {#each loop.seeds as seed}
                      <div class="bp-loop-seed">
                        <HoverIcon
                          type={seed.resource.kind}
                          name={seed.resource.name}
                          detailKind={seed.resource.kind}
                          quality={seed.resource.quality ?? undefined}
                          size={18}
                        />
                        <strong>{resourceLabel(seed.resource)} × {seed.per_machine * seed.machines}</strong>
                        <span>
                          {runtime.localizedName("recipe", seed.recipe)}{#if seed.recipe_quality && seed.recipe_quality !== "normal"}（{runtime.localizedName("quality", seed.recipe_quality)}）{/if}
                          · {seed.machines} 台{runtime.localizedName("entity", seed.machine)}{#if seed.machine_quality && seed.machine_quality !== "normal"}（{runtime.localizedName("quality", seed.machine_quality)}）{/if}
                        </span>
                        <span>每台{seed.fuel ? "燃料槽" : "原料槽"}放 {seed.per_machine} 个</span>
                      </div>
                    {:else}
                      <div class="bp-loop-seed">
                        <span>请手动预填</span>
                        <HoverIcon
                          type={loop.suggested_seed.kind}
                          name={loop.suggested_seed.name}
                          detailKind={loop.suggested_seed.kind}
                          quality={loop.suggested_seed.quality ?? undefined}
                          size={18}
                        />
                        <strong>{resourceLabel(loop.suggested_seed)}</strong>
                        <span>启动用量待确认</span>
                      </div>
                    {/each}
                    <div class="bp-loop-recipes muted">
                      涉及配方：{loop.recipes.map((r) => runtime.localizedName("recipe", r)).join(" → ")}
                    </div>
                  </div>
                {/each}
              </div>
            </div>
          {/if}

          <!-- ── 核心指标卡片 ── -->
          <div class="bp-metrics">
            <div class="bp-metric">
              <span class="eyebrow">蓝图尺寸</span>
              <strong class="mono">{result.bounding_box.width} × {result.bounding_box.height}</strong>
              <span class="bp-metric-sub">
                {result.bounding_box.area.toLocaleString("zh-CN")} 格²
                {#if result.compaction}
                  · {result.compaction.folded
                    ? `已 180° 折叠（原宽 ${result.compaction.straight_width}）`
                    : "直排未折叠"}
                {/if}
              </span>
            </div>
            <div class="bp-metric">
              <span class="eyebrow">实体规模</span>
              <strong class="mono">{result.total_entities.toLocaleString("zh-CN")}</strong>
              <span class="bp-metric-sub">
                {result.total_machines} 机器 · {result.total_beacons} 塔 · {result.total_poles} 杆 · {result.total_wires} 线
              </span>
            </div>
            <div class="bp-metric">
              {#if result.dense}
                <span class="eyebrow">生产机器占地率</span>
                <strong class="mono">{(100 * result.machine_area / result.bounding_box.area).toFixed(1)}%</strong>
                <span class="bp-metric-sub" title="蓝图总面积包含已添加的端口标注和沙盒设施">
                  机器 {result.machine_area.toLocaleString("zh-CN")} 格² · 按整张蓝图计算
                </span>
              {:else}
                <span class="eyebrow">总线轨道</span>
                <strong class="mono">{result.bus_item_rows + result.bus_fluid_rows} 道</strong>
                <span class="bp-metric-sub">
                  {result.bus_item_rows} 物品道 · {result.bus_fluid_rows} 流体道
                </span>
              {/if}
            </div>
            <div class="bp-metric">
              <span class="eyebrow">电网与管网</span>
              <strong class="mono">
                {result.verification.power_grid_components} 网 · {result.verification.max_pipe_extent}/{result.verification.pipeline_limit}
              </strong>
              <span class="bp-metric-sub">
                {result.verification.roundtrip_ok ? "编解码往返正常" : "编解码往返异常"}
              </span>
            </div>
          </div>

          <!-- ── 实际生效参数摘要 ── -->
          <div class="bp-effective-strip">
            <span class="eyebrow">实际生效</span>
            <span class="bp-effective-tag">
              {result.dense ? "无总线紧排" : result.production_lines.length > 1 ? "分区供料" : result.layout_comparison?.used_candidate ? "聚类优化布局" : result.balanced_bands ? "并行带均衡" : "主总线"}
            </span>
            <span class="bp-sep">·</span>
            <span class="bp-effective-item">
              <Icon type="item" name={result.effective_options.belt_name} size={15} />
              <span>{runtime.localizedName("item", result.effective_options.belt_name)}</span>
              <span class="mono muted">
                ({compactNumber(result.effective_options.belt_items_per_sec)}/s · {result.effective_options.stack_size}层)
              </span>
            </span>
            {#each [result.effective_options.underground_name, result.effective_options.splitter_name] as part}
              <span class="bp-sep">·</span>
              <span class="bp-effective-item">
                <Icon type="entity" name={part} size={15} />
                <span>{runtime.localizedName("entity", part)}</span>
              </span>
            {/each}
            <span class="bp-sep">·</span>
            <span class="bp-effective-item">
              <Icon type="entity" name={result.effective_options.pole_name} size={15} />
              <span>{runtime.localizedName("entity", result.effective_options.pole_name)}</span>
            </span>
            <span class="bp-sep">·</span>
            <span class="bp-effective-item">
              <Icon type="entity" name={result.effective_options.inserter_name} size={15} />
              <span>{runtime.localizedName("entity", result.effective_options.inserter_name)}</span>
              {#if result.effective_options.output_inserter_name}
                <span class="muted">
                  / 堆叠: {runtime.localizedName("entity", result.effective_options.output_inserter_name)}
                </span>
              {/if}
            </span>
            <span class="bp-sep">·</span>
            <span class="mono muted">
              {#if result.dense}
                左侧供料 · 右侧出货 · 分流和汇流已计入占地
              {:else}
                单束≤{result.effective_options.max_bundle_lanes}道 · 双排≥{result.effective_options.double_row_threshold}机
                {#if result.effective_options.pace_recovery}
                  · 成品出口已定速
                {/if}
              {/if}
            </span>
          </div>

          <!-- ── 内容切换页签 ── -->
          <div class="bp-tabs" role="tablist" aria-label="蓝图详情视图">
            <button
              type="button"
              class="bp-tab"
              class:active={activeTab === "overview"}
              role="tab"
              aria-selected={activeTab === "overview"}
              onclick={() => (activeTab = "overview")}
            >
              <span>蓝图字符串</span>
              <span class="tab-count mono">{result.blueprint_string.length} 字符</span>
            </button>
            <button
              type="button"
              class="bp-tab"
              class:active={activeTab === "ports"}
              role="tab"
              aria-selected={activeTab === "ports"}
              onclick={() => (activeTab = "ports")}
            >
              <span>接驳端口</span>
              <span class="tab-count mono">{totalPortItems}</span>
            </button>
            <button
              type="button"
              class="bp-tab"
              class:active={activeTab === "verify"}
              role="tab"
              aria-selected={activeTab === "verify"}
              onclick={() => (activeTab = "verify")}
            >
              <span>校核与提示</span>
              <span
                class="tab-count mono"
                class:warn-count={!result.verification_passed}
              >{diagBadgeCount}</span>
            </button>
          </div>

          {#if activeTab === "overview"}
            <div class="bp-tab-panel">
              {#if result.production_lines.length > 1}
                <div class="bp-inline-warnings">
                  <span>
                    {result.production_lines.length} 个生产区需要分别接入原料。
                    {#if result.additional_machines > 0}
                      分区后比单总线多用 {result.additional_machines} 台机器。
                    {/if}
                  </span>
                  <button type="button" class="bp-link-btn" onclick={() => (activeTab = "ports")}>
                    查看分区接驳图 →
                  </button>
                </div>
              {/if}
              <textarea
                class="bp-text mono"
                readonly
                rows="6"
                aria-label="Factorio 蓝图导入字符串"
                value={result.blueprint_string}
                onclick={(e) => (e.currentTarget as HTMLTextAreaElement).select()}
              ></textarea>
              {#if result.warnings.length > 0}
                <div class="bp-inline-warnings">
                  {#each result.warnings.slice(0, 3) as w, idx (`w-inline:${idx}`)}
                    <div class="bp-warn-line">• {w}</div>
                  {/each}
                  {#if result.warnings.length > 3}
                    <button
                      type="button"
                      class="bp-link-btn"
                      onclick={() => (activeTab = "verify")}
                    >查看全部 {result.warnings.length} 条提示与校核明细 →</button>
                  {/if}
                </div>
              {/if}
            </div>
          {:else if activeTab === "ports"}
            <div class="bp-tab-panel bp-ports-panel">
              {#if result.production_lines.some((line) => line.connections.length)}
                {#key result}
                  <BlueprintLines {result} {resourceLabel} {portRateText} />
                {/key}
                <div class="eyebrow">{result.production_lines.length > 1 ? "全部生产区合计" : "按资源合计"}</div>
              {/if}
              {#if totalPortItems === 0}
                <div class="muted bp-empty">无外部接驳端口或已转接口的地形机制。</div>
              {:else}
                <div class="bp-ports-columns">
                  {@render portFlowList("外部物品输入", "输入", result.ports.external_items)}
                  {@render portFlowList("外部流体输入", "输入", result.ports.external_fluids)}
                  {@render portFlowList("目标产出", "目标", result.ports.target_outputs)}
                  {@render portFlowList("溢流物品出口", "溢流", result.ports.overflow_items)}
                  {@render portFlowList("溢流流体出口", "溢流", result.ports.overflow_fluids)}
                  {@render portFlowList("地形机制物料需求", "地形需求", result.ports.terrain_demand_items)}
                  {@render portFlowList("地形机制流体需求", "地形需求", result.ports.terrain_demand_fluids)}
                </div>

                {#if result.converted_terrain_mechanics.length > 0}
                  <div class="bp-port-group">
                    <div class="bp-subhead">
                      <span>已转为总线接口的地形/非总线机制</span>
                      <span class="chip muted">{result.converted_terrain_mechanics.length} 项</span>
                    </div>
                    <div class="bp-terrain-list">
                      {#each result.converted_terrain_mechanics as mech, idx (`terrain:${idx}`)}
                        <div class="bp-terrain-row">
                          <div class="bp-terrain-head">
                            <span class="chip">{terrainKindLabel(mech.kind)}</span>
                            <span class="mono muted">×{compactNumber(mech.amount)}</span>
                          </div>
                          <div class="bp-terrain-flows">
                            {#each mech.converted_outputs as outFlow, oIdx (`out:${oIdx}`)}
                              <span class="bp-flow-pill">
                                <HoverIcon
                                  type={outFlow.resource.kind}
                                  name={outFlow.resource.name}
                                  detailKind={outFlow.resource.kind}
                                  quality={outFlow.resource.quality ?? undefined}
                                  size={16}
                                />
                                <span>+{resourceLabel(outFlow.resource)}</span>
                                <span class="mono muted">{portRateText(outFlow)}</span>
                              </span>
                            {/each}
                            {#each mech.converted_inputs as inFlow, iIdx (`in:${iIdx}`)}
                              <span class="bp-flow-pill demand">
                                <HoverIcon
                                  type={inFlow.resource.kind}
                                  name={inFlow.resource.name}
                                  detailKind={inFlow.resource.kind}
                                  quality={inFlow.resource.quality ?? undefined}
                                  size={16}
                                />
                                <span>-{resourceLabel(inFlow.resource)}</span>
                                <span class="mono muted">{portRateText(inFlow)}</span>
                              </span>
                            {/each}
                          </div>
                        </div>
                      {/each}
                    </div>
                  </div>
                {/if}
              {/if}
            </div>
          {:else}
            <div class="bp-tab-panel bp-verify-panel">
              <div class="bp-verify-summary">
                <div class="bp-kv-pill">
                  <span class="muted">碰撞</span>
                  <strong class="mono">{result.verification.tile_collisions.length}</strong>
                </div>
                <div class="bp-kv-pill">
                  <span class="muted">断电</span>
                  <strong class="mono">{result.verification.unpowered_entities.length}</strong>
                </div>
                <div class="bp-kv-pill">
                  <span class="muted">电网分量</span>
                  <strong class="mono">{result.verification.power_grid_components}</strong>
                </div>
                <div class="bp-kv-pill">
                  <span class="muted">机械臂</span>
                  <strong class="mono">{result.verification.invalid_inserters.length}</strong>
                </div>
                <div class="bp-kv-pill">
                  <span class="muted">地下带</span>
                  <strong class="mono">{result.verification.unpaired_undergrounds.length}</strong>
                </div>
                <div class="bp-kv-pill">
                  <span class="muted">物品运输</span>
                  <strong class="mono">{result.verification.item_transport_errors.length}</strong>
                </div>
                <div class="bp-kv-pill">
                  <span class="muted">流体运输</span>
                  <strong class="mono">{result.verification.fluid_transport_errors.length}</strong>
                </div>
                <div class="bp-kv-pill">
                  <span class="muted">插件塔</span>
                  <strong class="mono">
                    {result.verification.uncovered_beacons.length + result.verification.beacon_count_mismatches.length}
                  </strong>
                </div>
                <div class="bp-kv-pill">
                  <span class="muted">管网跨度</span>
                  <strong class="mono">
                    {result.verification.max_pipe_extent}/{result.verification.pipeline_limit}
                  </strong>
                </div>
              </div>

              {#if result.verification.pipeline_extent_exceeded}
                <div class="err-box">{result.verification.pipeline_extent_exceeded}</div>
              {/if}

              {#if result.warnings.length > 0}
                <div class="bp-port-group">
                  <div class="bp-subhead">
                    <span>生成提示</span>
                    <span class="chip muted">{result.warnings.length}</span>
                  </div>
                  <ul class="bp-warnings">
                    {#each result.warnings as w, idx (`warn:${idx}`)}
                      <li>{w}</li>
                    {/each}
                  </ul>
                </div>
              {/if}

              {@render verificationGroup("格子碰撞", result.verification.tile_collisions)}
              {@render verificationGroup("未供电实体", result.verification.unpowered_entities)}
              {@render verificationGroup("无效导线连接", result.verification.invalid_wires)}
              {@render verificationGroup("机械臂异常", result.verification.invalid_inserters)}
              {@render verificationGroup("未配对地下带", result.verification.unpaired_undergrounds)}
              {@render verificationGroup("物品运输诊断", result.verification.item_transport_errors)}
              {@render verificationGroup("流体运输诊断", result.verification.fluid_transport_errors)}
              {@render verificationGroup("未覆盖插件塔", result.verification.uncovered_beacons)}
              {@render verificationGroup("插件塔数量不符", result.verification.beacon_count_mismatches)}

              {#if result.warnings.length === 0 && verificationIssueCount === 0}
                <div class="muted bp-empty">静态校验通过，已检查布局、供电和运输连接。实际产量与启动时间仍需在游戏中验证。</div>
              {/if}
            </div>
          {/if}
        {/if}
      </div>

      <footer class="modal-foot">
        <span class="muted bp-foot-hint">
          {#if result && result.compaction}
            基线 {result.compaction.baseline_bounds.width}×{result.compaction.baseline_bounds.height} → 终版 {result.bounding_box.width}×{result.bounding_box.height}
          {:else}
            Factorio 2.1 工厂蓝图
          {/if}
        </span>
        <div class="bp-foot-actions">
          <button type="button" class="btn ghost" onclick={() => (open = false)}>关闭</button>
          <button
            type="button"
            class="btn"
            class:primary={isDirty || !result}
            disabled={generating || catalogLoading}
            onclick={() => void runGenerate()}
          >
            {generating ? "生成中…" : result ? "重新生成" : "生成蓝图"}
          </button>
          {#if result}
            <button
              type="button"
              class="btn"
              class:primary={!isDirty}
              class:on={copied}
              onclick={() => void copyBlueprintString()}
            >
              {copied ? "✓ 已复制" : "复制蓝图字符串"}
            </button>
          {/if}
        </div>
      </footer>
    </div>
  </div>
{/if}

<style>
  .backdrop {
    position: fixed;
    z-index: 50;
    inset: 0;
    display: grid;
    place-items: center;
    padding: 20px;
    background: var(--backdrop);
    backdrop-filter: blur(6px);
  }

  .bp-modal {
    width: min(800px, 100%);
    max-height: min(86vh, 840px);
    display: grid;
    grid-template-rows: auto minmax(0, 1fr) auto;
    gap: 12px;
    padding: 18px;
    background: var(--panel);
    border: 1px solid var(--line-strong);
    border-radius: var(--radius);
    box-shadow: var(--shadow-strong);
  }

  .modal-head {
    display: flex;
    align-items: flex-start;
    justify-content: space-between;
    gap: 12px;
    padding-bottom: 10px;
    border-bottom: 1px solid var(--line);
  }

  .modal-heading {
    display: grid;
    gap: 3px;
    min-width: 0;
  }

  .bp-title-row {
    display: flex;
    align-items: center;
    flex-wrap: wrap;
    gap: 8px;
  }

  .bp-title-row strong {
    font-size: 14px;
    font-weight: 700;
    letter-spacing: 0.01em;
  }

  .bp-body {
    min-height: 0;
    overflow-y: auto;
    display: grid;
    align-content: start;
    gap: 12px;
    padding-right: 2px;
  }

  .bp-config-card {
    display: grid;
    gap: 10px;
    padding: 12px;
    background: var(--panel-elev);
    border: 1px solid var(--line);
    border-radius: var(--radius-sm);
  }

  .bp-strategy-section {
    display: grid;
    gap: 6px;
    padding-bottom: 10px;
    border-bottom: 1px solid var(--line);
  }

  .bp-strategy-head {
    display: flex;
    align-items: center;
    justify-content: space-between;
    gap: 8px;
  }

  .bp-strategy-hint {
    color: var(--faint);
    font-size: 10px;
  }

  .bp-strategy-grid {
    display: grid;
    grid-template-columns: repeat(2, minmax(0, 1fr));
    gap: 8px;
  }

  @media (max-width: 640px) {
    .bp-strategy-grid {
      grid-template-columns: 1fr;
    }
  }

  .bp-strategy-card {
    display: grid;
    gap: 4px;
    padding: 8px 10px;
    text-align: left;
    color: var(--muted);
    background: var(--panel);
    border: 1px solid var(--line);
    border-radius: var(--radius-sm);
    cursor: pointer;
    transition:
      border-color var(--transition-fast),
      background var(--transition-fast),
      color var(--transition-fast);
  }

  .bp-strategy-card:hover {
    color: var(--text);
    background: var(--card-hover);
    border-color: var(--line-strong);
  }

  .bp-strategy-card.active {
    color: var(--text);
    background: var(--accent-dim);
    border-color: var(--accent-line);
    box-shadow: inset 2px 0 0 var(--accent);
  }

  .bp-strategy-top {
    display: flex;
    align-items: center;
    gap: 6px;
    font-size: 11.5px;
  }

  .bp-strategy-top strong {
    font-weight: 650;
  }

  .bp-radio-dot {
    width: 11px;
    height: 11px;
    flex: 0 0 auto;
    border-radius: 50%;
    border: 1.5px solid var(--line-strong);
    background: var(--input-bg);
    position: relative;
  }

  .bp-strategy-card.active .bp-radio-dot {
    border-color: var(--accent);
  }

  .bp-strategy-card.active .bp-radio-dot::after {
    content: "";
    position: absolute;
    inset: 2px;
    border-radius: 50%;
    background: var(--accent);
  }

  .bp-strategy-tag {
    margin-left: auto;
    padding: 0 5px;
    border-radius: 999px;
    background: var(--panel-elev);
    border: 1px solid var(--line);
    color: var(--faint);
    font-size: 9.5px;
    font-weight: 600;
    line-height: 1.5;
  }

  .bp-strategy-card.active .bp-strategy-tag {
    color: var(--text);
    border-color: var(--accent-line);
  }

  .bp-strategy-desc {
    padding-left: 17px;
    color: var(--muted);
    font-size: 10px;
    line-height: 1.4;
  }

  .bp-config-grid {
    display: grid;
    grid-template-columns: repeat(3, minmax(0, 1fr));
    gap: 10px;
    align-items: end;
  }

  @media (max-width: 680px) {
    .bp-config-grid {
      grid-template-columns: 1fr;
    }
  }

  .bp-select-wrap {
    display: flex;
    align-items: center;
    gap: 6px;
    min-width: 0;
  }

  .bp-select-wrap select {
    flex: 1 1 auto;
    min-width: 0;
    min-height: 28px;
    padding: 0 8px;
    color: var(--text);
    background: var(--input-bg);
    border: 1px solid var(--line-strong);
    border-radius: var(--radius-sm);
    font-size: 11.5px;
    transition: border-color var(--transition-fast), box-shadow var(--transition-fast);
  }

  .bp-select-wrap select:focus {
    border-color: var(--accent);
    outline: none;
    box-shadow: 0 0 0 1px var(--accent);
  }

  .bp-label-meta {
    margin-left: 4px;
    color: var(--muted);
    font-weight: 500;
    letter-spacing: 0;
    text-transform: none;
  }

  .bp-stack-row {
    display: flex;
    align-items: center;
    gap: 6px;
  }

  .bp-stack-row input {
    width: 68px;
    min-height: 28px;
    padding: 0 8px;
    color: var(--text);
    background: var(--input-bg);
    border: 1px solid var(--line-strong);
    border-radius: var(--radius-sm);
    font-size: 11.5px;
  }

  .bp-stack-row input:focus {
    border-color: var(--accent);
    outline: none;
    box-shadow: 0 0 0 1px var(--accent);
  }

  .bp-rate-hint {
    color: var(--muted);
    font-size: 10.5px;
    white-space: nowrap;
  }

  .bp-toggles {
    display: flex;
    flex-wrap: wrap;
    gap: 6px 16px;
    padding-top: 2px;
  }

  .bp-toggles .check {
    margin: 0;
    font-size: 11px;
  }

  .bp-advanced-wrap {
    border-top: 1px solid var(--line);
    padding-top: 8px;
    display: grid;
    gap: 8px;
  }

  .bp-advanced-head {
    display: flex;
    align-items: center;
    justify-content: space-between;
    gap: 8px;
  }

  .bp-advanced-toggle {
    display: inline-flex;
    align-items: center;
    gap: 6px;
    padding: 2px 0;
    border: 0;
    background: transparent;
    color: var(--muted);
    font-size: 11px;
    font-weight: 600;
    cursor: pointer;
    transition: color var(--transition-fast);
  }

  .bp-advanced-toggle:hover {
    color: var(--text);
  }

  .chev {
    width: 10px;
    font-size: 9px;
    color: var(--faint);
  }

  .bp-mini-btn {
    min-height: 22px;
    padding: 0 8px;
    font-size: 10.5px;
  }

  .bp-advanced-rows {
    display: grid;
    gap: 8px;
  }

  .bp-advanced-grid {
    display: grid;
    grid-template-columns: repeat(3, minmax(0, 1fr));
    gap: 8px 10px;
  }

  .bp-advanced-pair {
    display: grid;
    grid-template-columns: repeat(2, minmax(0, 1fr));
    gap: 8px 10px;
  }

  @media (max-width: 680px) {
    .bp-advanced-grid,
    .bp-advanced-pair {
      grid-template-columns: 1fr;
    }
  }

  .bp-loading-card {
    padding: 20px 14px;
    text-align: center;
    color: var(--muted);
    background: var(--panel-elev);
    border: 1px solid var(--line);
    border-radius: var(--radius-sm);
    font-size: 11.5px;
  }

  .bp-stale-strip {
    display: flex;
    align-items: center;
    justify-content: space-between;
    gap: 10px;
    padding: 7px 10px;
    background: var(--accent-dim);
    border: 1px solid var(--accent-line);
    border-radius: var(--radius-sm);
    font-size: 11px;
    color: var(--text);
  }

  .bp-comparison-card {
    display: grid;
    gap: 8px;
    padding: 10px 12px;
    background: var(--panel-elev);
    border: 1px solid var(--line);
    border-left: 3px solid var(--line-strong);
    border-radius: var(--radius-sm);
    font-size: 11px;
  }

  .bp-comparison-card.tone-ok {
    background: color-mix(in srgb, var(--ok-dim) 60%, var(--panel-elev));
    border-color: var(--ok-line);
    border-left-color: var(--ok);
  }

  .bp-comparison-card.tone-warn {
    background: color-mix(in srgb, var(--warn-dim) 60%, var(--panel-elev));
    border-color: var(--warn-line);
    border-left-color: var(--warn);
  }

  .bp-compare-head {
    display: flex;
    align-items: center;
    justify-content: space-between;
    gap: 8px;
  }

  .bp-compare-title {
    display: flex;
    align-items: center;
    gap: 8px;
  }

  .bp-compare-title strong {
    font-size: 12px;
    font-weight: 700;
  }

  .bp-compare-metrics {
    display: grid;
    grid-template-columns: 1fr;
    gap: 6px;
  }

  .bp-compare-metrics.has-pipe {
    grid-template-columns: repeat(2, minmax(0, 1fr));
  }

  @media (max-width: 640px) {
    .bp-compare-metrics.has-pipe {
      grid-template-columns: 1fr;
    }
  }

  .bp-compare-cell {
    display: flex;
    align-items: center;
    justify-content: space-between;
    gap: 8px;
    padding: 6px 8px;
    background: color-mix(in srgb, var(--panel) 78%, transparent);
    border: 1px solid var(--line);
    border-radius: var(--radius-sm);
    font-size: 10.5px;
  }

  .bp-compare-val {
    display: inline-flex;
    align-items: center;
    gap: 4px;
    font-size: 11px;
  }

  .bp-arrow {
    color: var(--faint);
  }

  .bp-delta {
    padding: 0 5px;
    border-radius: 999px;
    background: var(--panel-elev);
    border: 1px solid var(--line);
    color: var(--muted);
    font-size: 9.5px;
    font-weight: 650;
    line-height: 1.5;
  }

  .bp-delta.better {
    color: var(--ok);
    background: var(--ok-dim);
    border-color: var(--ok-line);
  }

  .bp-delta.worse {
    color: var(--warn);
    background: var(--warn-dim);
    border-color: var(--warn-line);
  }

  .bp-compare-reason {
    margin: 0;
    color: var(--muted);
    font-size: 10.5px;
    line-height: 1.4;
  }

  .bp-alert-warn {
    display: grid;
    gap: 8px;
    padding: 10px 12px;
    background: var(--warn-dim);
    border: 1px solid var(--warn-line);
    border-left: 3px solid var(--warn);
    border-radius: var(--radius-sm);
    font-size: 11px;
  }

  .bp-alert-head {
    display: grid;
    gap: 2px;
  }

  .bp-alert-head strong {
    color: var(--warn);
    font-size: 11.5px;
    font-weight: 700;
  }

  .bp-loop-list {
    display: grid;
    gap: 6px;
  }

  .bp-loop-item {
    display: grid;
    gap: 2px;
    padding: 6px 8px;
    background: color-mix(in srgb, var(--panel) 65%, transparent);
    border: 1px solid var(--warn-line);
    border-radius: var(--radius-sm);
  }

  .bp-loop-seed {
    display: flex;
    flex-wrap: wrap;
    overflow-wrap: anywhere;
    align-items: center;
    gap: 6px;
    font-size: 11.5px;
  }

  .bp-loop-recipes {
    font-size: 10.5px;
    overflow-wrap: anywhere;
  }

  .bp-metrics {
    display: grid;
    grid-template-columns: repeat(4, minmax(0, 1fr));
    gap: 8px;
  }

  @media (max-width: 680px) {
    .bp-metrics {
      grid-template-columns: repeat(2, minmax(0, 1fr));
    }
  }

  .bp-metric {
    display: grid;
    gap: 2px;
    padding: 8px 10px;
    background: var(--panel-elev);
    border: 1px solid var(--line);
    border-radius: var(--radius-sm);
  }

  .bp-metric strong {
    font-size: 14px;
    font-weight: 700;
    line-height: 1.25;
  }

  .bp-metric-sub {
    color: var(--muted);
    font-size: 10px;
    line-height: 1.35;
  }

  .bp-effective-strip {
    display: flex;
    align-items: center;
    flex-wrap: wrap;
    gap: 6px;
    padding: 6px 10px;
    background: var(--card);
    border: 1px solid var(--line);
    border-radius: var(--radius-sm);
    font-size: 10.5px;
  }

  .bp-effective-tag {
    padding: 1px 6px;
    background: var(--panel);
    border: 1px solid var(--line-strong);
    border-radius: 999px;
    color: var(--text);
    font-size: 10px;
    font-weight: 600;
  }

  .bp-effective-item {
    display: inline-flex;
    align-items: center;
    gap: 4px;
  }

  .bp-sep {
    color: var(--faint);
  }

  .bp-tabs {
    display: grid;
    grid-template-columns: repeat(3, minmax(0, 1fr));
    gap: 4px;
    padding: 3px;
    background: var(--panel-elev);
    border: 1px solid var(--line);
    border-radius: var(--radius-sm);
  }

  .bp-tab {
    display: inline-flex;
    align-items: center;
    justify-content: center;
    gap: 6px;
    min-height: 26px;
    padding: 3px 8px;
    color: var(--muted);
    background: transparent;
    border: 0;
    border-radius: 3px;
    font-size: 11px;
    font-weight: 600;
    cursor: pointer;
    transition: color var(--transition-fast), background-color var(--transition-fast);
  }

  .bp-tab:hover {
    color: var(--text);
  }

  .bp-tab.active {
    color: var(--text);
    background: var(--card);
    box-shadow: var(--shadow-sm);
  }

  .tab-count {
    padding: 0 5px;
    border-radius: 999px;
    background: var(--panel);
    border: 1px solid var(--line);
    color: var(--muted);
    font-size: 9.5px;
    line-height: 1.4;
  }

  .tab-count.warn-count {
    color: var(--warn);
    border-color: var(--warn-line);
    background: var(--warn-dim);
  }

  .bp-tab-panel {
    display: grid;
    gap: 8px;
    min-width: 0;
  }

  .bp-text {
    width: 100%;
    resize: vertical;
    padding: 10px;
    color: var(--text);
    background: var(--input-bg);
    border: 1px solid var(--line-strong);
    border-radius: var(--radius-sm);
    font-size: 10.5px;
    line-height: 1.45;
  }

  .bp-text:focus {
    border-color: var(--accent);
    outline: none;
    box-shadow: 0 0 0 1px var(--accent);
  }

  .bp-inline-warnings {
    display: grid;
    gap: 3px;
    padding: 8px 10px;
    background: var(--panel-elev);
    border: 1px solid var(--line);
    border-radius: var(--radius-sm);
    font-size: 10.5px;
    color: var(--muted);
  }

  .bp-warn-line {
    overflow-wrap: anywhere;
  }

  .bp-link-btn {
    justify-self: start;
    padding: 2px 0 0;
    border: 0;
    background: transparent;
    color: var(--text);
    font-size: 10.5px;
    font-weight: 600;
    cursor: pointer;
  }

  .bp-link-btn:hover {
    text-decoration: underline;
  }

  .bp-ports-columns {
    display: grid;
    grid-template-columns: repeat(2, minmax(0, 1fr));
    gap: 10px;
  }

  @media (max-width: 640px) {
    .bp-ports-columns {
      grid-template-columns: 1fr;
    }
  }

  .bp-port-group {
    display: grid;
    align-content: start;
    gap: 6px;
    padding: 10px;
    background: var(--panel-elev);
    border: 1px solid var(--line);
    border-radius: var(--radius-sm);
  }

  .bp-subhead {
    display: flex;
    align-items: center;
    justify-content: space-between;
    gap: 6px;
    padding-bottom: 5px;
    border-bottom: 1px solid var(--line);
    font-size: 11px;
    font-weight: 650;
  }

  .bp-port-rows {
    display: grid;
    gap: 3px;
  }

  .bp-port-row {
    display: flex;
    align-items: center;
    gap: 6px;
    min-width: 0;
    padding: 2px 4px;
    border-radius: var(--radius-sm);
  }

  .bp-port-row:hover {
    background: var(--card-hover);
  }

  .bp-port-name {
    flex: 1 1 auto;
    min-width: 0;
    overflow: hidden;
    text-overflow: ellipsis;
    white-space: nowrap;
    font-size: 11px;
  }

  .bp-port-rate {
    flex: 0 0 auto;
    font-size: 10.5px;
    font-weight: 600;
    color: var(--text);
  }

  .bp-terrain-list {
    display: grid;
    gap: 6px;
  }

  .bp-terrain-row {
    display: grid;
    gap: 6px;
    padding: 6px 8px;
    background: var(--card);
    border: 1px solid var(--line);
    border-radius: var(--radius-sm);
  }

  .bp-terrain-head {
    display: flex;
    align-items: center;
    gap: 6px;
    font-size: 11px;
  }

  .bp-terrain-flows {
    display: flex;
    flex-wrap: wrap;
    gap: 6px;
  }

  .bp-flow-pill {
    display: inline-flex;
    align-items: center;
    gap: 4px;
    padding: 2px 6px;
    background: var(--panel);
    border: 1px solid var(--line);
    border-radius: var(--radius-sm);
    font-size: 10.5px;
  }

  .bp-flow-pill.demand {
    border-color: var(--warn-line);
  }

  .bp-verify-summary {
    display: grid;
    grid-template-columns: repeat(4, minmax(0, 1fr));
    gap: 6px;
  }

  @media (max-width: 640px) {
    .bp-verify-summary {
      grid-template-columns: repeat(2, minmax(0, 1fr));
    }
  }

  .bp-kv-pill {
    display: flex;
    align-items: center;
    justify-content: space-between;
    gap: 6px;
    padding: 6px 8px;
    background: var(--panel-elev);
    border: 1px solid var(--line);
    border-radius: var(--radius-sm);
    font-size: 10.5px;
  }

  .bp-warnings {
    margin: 0;
    padding-left: 16px;
    font-size: 11px;
    color: var(--muted);
    display: grid;
    gap: 3px;
  }

  .bp-diag-details {
    padding: 8px 10px;
    background: var(--panel-elev);
    border: 1px solid var(--line);
    border-radius: var(--radius-sm);
  }

  .bp-diag-details summary {
    display: flex;
    align-items: center;
    justify-content: space-between;
    gap: 8px;
    font-size: 11px;
    font-weight: 650;
    cursor: pointer;
  }

  .bp-diag-list {
    margin: 6px 0 0;
    padding-left: 16px;
    font-size: 10px;
    color: var(--muted);
    display: grid;
    gap: 3px;
    overflow-wrap: anywhere;
  }

  .bp-empty {
    padding: 14px 8px;
    text-align: center;
    font-size: 11px;
  }

  .modal-foot {
    display: flex;
    align-items: center;
    justify-content: space-between;
    gap: 12px;
    padding-top: 12px;
    border-top: 1px solid var(--line);
  }

  .bp-foot-hint {
    font-size: 10.5px;
    font-family: var(--mono);
  }

  .bp-foot-actions {
    display: flex;
    align-items: center;
    gap: 6px;
  }
</style>
