<script lang="ts">
  import ProcessChoices from "./ProcessChoices.svelte";
  import LocationPicker from "./LocationPicker.svelte";
  import { iconTypeForKind } from "./icon-types";
  // 跨普通/宇宙工作区共享的机制配置与编辑动作；不负责流展开或流量区渲染。
  import { runtime } from "$lib/runtime/store.svelte.ts";
  import { untrack } from 'svelte';
  import HoverIcon from "./HoverIcon.svelte";
  import Icon from "./Icon.svelte";
  import SecondaryMenu from "./SecondaryMenu.svelte";
  import QuickMenu from "./QuickMenu.svelte";
  import { groupModules } from "./mechanic-layout";
  import ModuleEditor from "./ModuleEditor.svelte";
  import { isCargoKind, mechanicKindLabels, mechanicPrimary, mechanicUnit } from "$lib/mechanics/presentation";
  import { compactNumber } from "$lib/format";
  import { underflowed } from "./input";
  import { beginEdit, continueEdit, editGuard, sameEdit } from "./edit-guard";
  import { acceptsFuelFluid, fuelDevice, type MechanicActions } from "$lib/mechanics/actions";
  import type { TemperatureEdit_Serialize as TemperatureEdit } from "$lib/runtime/bindings";
  import type { CatalogKind, DispatchResult, MechanicEntry, EditorFacts } from "$lib/runtime/types";



  let {
    entry,
    solution = null,
    project,
    factory,
    actions,
    onInteractionChange,
    onRevealInNetwork,
  }: {
    entry: MechanicEntry;
    solution?: { amount: number; cost: number } | null;
    /** 当前项目/工厂作用域（用于太阳能配平等环境计算）。 */
    project: number;
    factory: number;
    actions: MechanicActions;
    onInteractionChange?: (active: boolean) => void;
    onRevealInNetwork?: (mechanicId: number) => void;
  } = $props();

  const onPick = (kind: CatalogKind | 'beacon-module', a?: number, b?: number) => actions.pick(entry.id, kind, a, b);
  const onToggleEnabled = () => actions.commands.setMechanicEnabled(entry.id, !entry.enabled).catch(() => {});
  const onAddBeacon = () => actions.addBeacon(entry.id);
  const onPickFuel = () => actions.pickFuel(entry.id);
  $effect(() => {
    const owner = actions, id = entry.id;
    return () => owner?.cancelPending(id);
  });

  function focusNumber(event: FocusEvent) {
    beginEdit(event.currentTarget as HTMLInputElement, project);
  }

  async function saveNumber(
    field: HTMLInputElement, read: () => number | null | undefined,
    update: (commands: MechanicActions["commands"], value: number | null) => Promise<DispatchResult>,
  ) {
    if (!field.validity.valid || underflowed(field)) return;
    const raw = field.value;
    const value = raw === "" ? null : field.valueAsNumber;
    if (value != null && (!Number.isFinite(value) || (field.step !== "any" && !Number.isInteger(value)))) return;
    const expected = editGuard(field, project);
    const commands = runtime.mechanicCommands(actions.commands.scope, expected);
    try {
      const receipt = await update(commands, value);
      continueEdit(field, expected, raw, receipt);
    } catch {
      // The store reports stale edits and refreshes the authoritative data.
      if (sameEdit(field, expected, raw)) field.value = String(read() ?? "");
    }
  }

  // 太阳能配平信息（平均出力 / 周期溢出总电量 / 蓄电器配比）
  let solarBalanceInfo = $state<import("$lib/runtime/types").SolarBalance | null>(null);
  const environmentKey = $derived(runtime.mechanicEnvironmentKey(actions.commands.scope, entry));
  $effect(() => {
    if (entry.mechanic.type !== "solar") {
      solarBalanceInfo = null;
      return;
    }
    // 工厂或宇宙环境变化时同样需要使已显示的太阳能配平结果失效。
    void environmentKey; void runtime.flowRevision;
    void entry.location; void entry.mechanic.solar_panel; void entry.mechanic.accumulator;
    let alive = true;
    solarBalanceInfo = null;
    const request = untrack(() => runtime.loadSolarBalance(actions.commands.scope, entry));
    request.then((info) => {
        if (alive) solarBalanceInfo = info;
      })
      .catch(() => {
        if (alive) solarBalanceInfo = null;
      });
    return () => {
      alive = false;
    };
  });

  let kind = $derived(entry.mechanic.type);
  const launch = $derived(entry.mechanic.launch);
  const chosenSilo = $derived(typeof launch === "object" ? launch.silo : null);
  const siloLabel = (name: string) => runtime.localizedName("entity", name) || name;
  const launchLabel = $derived(chosenSilo ? siloLabel(chosenSilo) : launch === "weight" ? "按重量" : "按槽位");
  let solarOrbit = $derived(
    kind === "solar" &&
      (entry.location ? entry.location.kind === "space" :
        runtime.document?.projects.find(p => p.id === project)?.factories.find(f => f.id === factory)?.settings.surface != null),
  );
  let solarContinuous = $derived(solarOrbit || !!solarBalanceInfo?.continuous_daylight);

  const primary = $derived(mechanicPrimary(entry.mechanic));
  const primaryName = $derived(primary.name);
  const primaryIcon = $derived(iconTypeForKind(primary.kind));
  let machineName = $derived(entry.mechanic.machine?.id ?? "");
  let fluidName = $derived(entry.mechanic.fluid ?? "");

  // The same generator row can refer to a fluid or a solid-fuel device.
  const device = $derived(kind === "generator"
    ? { kind: "generator" as const, id: primaryName }
    : fuelDevice(entry.mechanic));
  const deviceKind = $derived(device?.kind);
  const deviceId = $derived(device?.id);
  const prototypeKey = $derived(runtime.prototypeKey);
  let menus = $state({ process: false, modules: false, settings: false, actions: false });
  // Undefined is a pending lookup. Null is a draft without a matching
  // prototype, where the same saved roles remain editable as in native.
  let detail = $state.raw<EditorFacts | null>();
  const fuel = $derived(entry.mechanic.fuel);
  const fluidFuel = $derived(fuel?.kind === "fluid" ? fuel : null);
  const readsFuelTemperature = $derived(fluidFuel && kind !== "fusion-reactor" &&
    (detail === null || (detail?.machine_energy_source === "fluid" && acceptsFuelFluid(detail, fluidFuel.fluid))));
  const burnerGenerator = $derived(kind === "generator" && detail?.machine_energy_source === "burner");
  const unknownGenerator = $derived(kind === "generator" && !!primaryName && detail === undefined && !fluidName);
  const hasInputTemperature = $derived("temperature" in entry.mechanic && !burnerGenerator && !unknownGenerator);
  const heatFloor = $derived(detail === null && kind === "boiler" ? 15 :
    detail?.heat_working_temperature == null ? null : Math.max(15, detail.heat_working_temperature));
  let invalidHeat = $state(false);
  function validateHeat(field: HTMLInputElement) {
    const floor = heatFloor ?? 15;
    invalidHeat = field.validity.badInput || (field.value !== "" &&
      (!Number.isFinite(field.valueAsNumber) || field.valueAsNumber <= floor));
    field.setCustomValidity(invalidHeat ? `供热温度需高于 ${floor} ℃` : "");
    return !invalidHeat;
  }
  $effect(() => {
    detail = undefined;
    invalidHeat = false;
    if (!deviceKind || deviceKind === "fusion-reactor" ||
        (deviceKind === "reactor" && !menus.settings)) return;
    if (!deviceId) {
      detail = null;
      return;
    }
    const source = prototypeKey;
    const kind = deviceKind, id = deviceId;
    let alive = true;
    untrack(() => runtime.getEditorFacts(kind, id)).then(result => {
      if (alive && source === prototypeKey) detail = result;
    });
    return () => {
      alive = false;
    };
  });
  const primaryQuality = $derived(primary.quality);
  let machineQuality = $derived(entry.mechanic.machine?.quality ?? "normal");
  // 本地化显示名（无翻译回退内部 id）
  let primaryLabel = $derived(primary.mode ?? (primaryName ? runtime.localizedName(primary.kind, primaryName) : ""));
  const neighbourEstimate = $derived(
    kind === "reactor" || kind === "fusion-reactor"
      ? (runtime.projectFor(actions.commands.scope)?.settings.reactor_neighbours?.[primaryName] ?? 3)
      : 3,
  );
  let machineLabel = $derived(machineName ? runtime.localizedName(machineKind(), machineName) : "");
  let fluidLabel = $derived(fluidName ? runtime.localizedName("fluid", fluidName) : "");
  function machineKind(): CatalogKind {
    if (kind === "mining") return "mining-machine";
    // 抽水机（offshore pump）不在制造机目录里，按实体名做本地化。
    if (kind === "tile-extract" || kind === "process") return "entity";
    return "machine";
  }

  /** 燃料显示名：Fuel::Item → 物品（带品质），Fuel::Fluid → 流体。 */
  function fuelLabel(fuel: import("$lib/runtime/types").Fuel | null | undefined): string {
    if (!fuel) return "燃料：自动";
    if (fuel.kind === "fluid") return runtime.localizedName("fluid", fuel.fluid) || fuel.fluid;
    const name = runtime.localizedName("item", fuel.item.id) || fuel.item.id;
    const quality = fuel.item.quality;
    return quality === "normal" ? name : name + " · " + (runtime.localizedName("quality", quality) || quality);
  }

  function resetFuel(value: import("$lib/runtime/types").Fuel | null) {
    actions.cancelPending(entry.id);
    const commands = runtime.mechanicCommands(actions.commands.scope, runtime.captureEdit(project));
    return commands.setFuel(entry.id, value).catch(() => {});
  }

  function moreActions() {
    const reveal = onRevealInNetwork, id = entry.id;
    const scope = actions.commands.scope;
    const commands = runtime.mechanicCommands(scope, runtime.captureEdit(scope.project));
    return [
      ...(reveal ? [{ label: "在网络定位", run: () => reveal(id) }] : []),
      { label: "克隆机制", run: () => commands.cloneMechanic(id).catch(() => {}) },
      { label: "移除机制", run: () => commands.removeMechanic(id).catch(() => {}), danger: true },
    ];
  }

  function menuChanged(menu: "modules" | "settings" | "process", open: boolean) {
    if (!open && menus[menu]) actions.cancelPending(entry.id);
    menus[menu] = open;
  }
  $effect(() => { onInteractionChange?.(Object.values(menus).some(Boolean)); });
  let moduleGroups = $derived(groupModules(entry.mechanic.module_config?.modules ?? []));
  let beacons = $derived(entry.mechanic.module_config?.beacons ?? []);
  let beaconCount = $derived(beacons.reduce((sum, beacon) => sum + beacon.count, 0));
  let hasMachine = $derived(kind === "recipe" || kind === "mining" || kind === "tile-extract");
  let hasModules = $derived(kind === "recipe" || kind === "mining");
  const canPickFuel = $derived(!!deviceId && kind !== "generator" && (kind === "fusion-reactor" ||
    detail?.machine_energy_source === "burner" || detail?.machine_energy_source === "fluid"));
  const hasSettings = $derived(!!fuel || canPickFuel || hasInputTemperature ||
    kind === "reactor" || kind === "fusion-reactor" || kind === "solar" || kind === "item-launch");
  $effect(() => {
    // Clearing an inactive fuel can remove the entire menu mid-interaction.
    if (!hasSettings && menus.settings) menuChanged("settings", false);
  });
  const amountUnit = $derived(mechanicUnit(kind));
  const kindText = $derived(mechanicKindLabels[kind]);
  const qualitySuffix = $derived(
    primaryQuality && primaryQuality !== "normal"
      ? ` (${runtime.localizedName("quality", primaryQuality)})`
      : "",
  );
  const displayTitle = $derived(
    primaryLabel ? `${primaryLabel}${qualitySuffix}` : `未设置${kindText}`,
  );
</script>

{#snippet fluidTemperature(
  label: string, value: number | null | undefined, title: string,
  edit: (temperature: number | null) => TemperatureEdit, placeholder = "默认", ariaLabel?: string,
)}
  <label class="sub temp" {title}>
    {label}
    <input type="number" step="any"
      aria-label={ariaLabel} value={value ?? ""} {placeholder}
      onfocus={focusNumber}
      oninput={event => {
        const field = event.currentTarget;
        field.setCustomValidity(underflowed(field) ? "温度过小，无法表示。请输入有效温度或清空。" : "");
      }}
      onchange={event => saveNumber(event.currentTarget, () => value,
        (commands, n) => commands.setTemperature(entry.id, edit(n)))}
    />
  </label>
{/snippet}

<div class="identity" class:off={!entry.enabled} data-mechanic-editor={entry.id} aria-label={`${kindText}：${primaryLabel}`}>
    <div class="title-row">
      <span class="primary-title" title={displayTitle}>{displayTitle}</span>
      <span class="kind-label" title={kindText}>{(hasMachine || primary.mode) && machineLabel ? machineLabel : kindText}</span>
    </div>
    <div class="configuration">
      {#if entry.location}
        <LocationPicker {project} value={entry.location} planetsOnly={isCargoKind(kind)} label="机制地点"
          onChange={(location, expected) => actions.setLocation(entry.id, location, expected).catch(() => {})} />
      {/if}
      {#if entry.mechanic.process}
        <SecondaryMenu title="选择脚本生产方式" onOpenChange={(open) => menuChanged("process", open)}>
          {#snippet trigger(toggle, open)}
            <button class="icon-btn primary" aria-label="更换脚本生产方式" aria-haspopup="dialog" aria-expanded={open} onclick={toggle}>
              <HoverIcon type="entity" name={primaryName || "+"} size={24} quality={primaryQuality} hint="点击更换脚本生产方式" />
            </button>
          {/snippet}
          {#snippet children(close)}
            <ProcessChoices choose={key => {
              close();
              actions.commands.setProcess(entry.id, key).catch(() => {});
            }} />
          {/snippet}
        </SecondaryMenu>
      {:else}
        <button class="icon-btn primary" aria-label={`更换${kindText}：${primaryLabel || "未设置"}`} onclick={() => onPick(primary.kind)}>
          <HoverIcon type={primaryIcon} name={primaryName || "+"} size={24} detailKind={primaryName ? primary.kind : undefined} quality={primaryQuality} hint={primaryName ? `点击更换${kindText}` : undefined} />
        </button>
      {/if}
      {#if hasMachine}
        <button class="icon-btn machine-button" aria-label={`更换机器：${machineLabel || "未选择"}`}
          onclick={() => onPick(kind === "tile-extract" ? "offshore-pump" : machineKind())}>
          <HoverIcon type="entity" name={machineName || "+"} size={24} detailKind={machineName ? machineKind() : undefined} quality={machineQuality} hint={machineName ? "点击更换机器" : undefined} />
        </button>
      {:else if kind === "tile-dispose"}
        <button class="icon-btn" aria-label="选择可销毁物品的地格" onclick={() => onPick("tile")}>
          <HoverIcon type="tile" name={entry.mechanic.tile || "+"} size={24} detailKind={entry.mechanic.tile ? "tile" : undefined} hint={entry.mechanic.tile ? "点击更换地格" : undefined} />
        </button>
      {:else if unknownGenerator}
        <span class="sub">等待发电机原型</span>
      {:else if burnerGenerator}
        <span class="sub" title="使用对应类别的燃料转换机制供能">燃料 · {detail?.burner_fuel_categories.join(" / ")}</span>
      {:else if kind === "generator" || kind === "boiler"}
        <button class="icon-btn" aria-label={`更换流体：${fluidLabel || "未选择"}`} onclick={() => onPick("fluid")}>
          <HoverIcon type="fluid" name={fluidName || "+"} size={24} detailKind={fluidName ? "fluid" : undefined} hint={fluidName ? "点击更换流体" : undefined} />
        </button>
      {:else if kind === "solar" && !solarContinuous}
        <button class="icon-btn" aria-label="更换蓄电器" onclick={() => onPick("accumulator")}>
          <HoverIcon type="entity" name={entry.mechanic.accumulator?.id || "+"} size={24} quality={entry.mechanic.accumulator?.quality} detailKind={entry.mechanic.accumulator ? "accumulator" : undefined} hint={entry.mechanic.accumulator ? "点击更换蓄电器" : undefined} />
        </button>
      {/if}
      {#if hasModules}
        <SecondaryMenu title="插件与插件塔" onOpenChange={(open) => menuChanged("modules", open)}>
          {#snippet trigger(toggle, open)}
            {@const previewSummary = `编辑插件与插件塔：${entry.mechanic.module_config?.modules.length ?? 0} 个机器插件，${beaconCount} 座塔（${beacons.length} 组配置）`}
            <button class="config-preview" onclick={toggle} aria-expanded={open} aria-haspopup="dialog"
              aria-label={previewSummary}
              title={!moduleGroups.length && !beacons.length ? previewSummary : undefined}>
              {#each moduleGroups.slice(0, 2) as group}
                <span class="preview-item"><HoverIcon type="item" name={group.item.id} detailKind="module" quality={group.item.quality} size={18} hint="点击编辑插件与插件塔" /><small>×{group.count}</small></span>
              {/each}
              {#if moduleGroups.length > 2}<small>+{moduleGroups.length - 2}种</small>{/if}
              {#each beacons.slice(0, 1) as beacon}
                <span class="preview-item"><HoverIcon type="entity" name={beacon.beacon.id} detailKind="beacon" quality={beacon.beacon.quality} size={18} hint="点击编辑插件与插件塔" /><small>×{beacon.count}</small></span>
                {#each beacon.modules.slice(0, 1) as [module, count]}
                  <span class="preview-item tower-module"><HoverIcon type="item" name={module.id} detailKind="module" quality={module.quality} size={18} hint="点击编辑插件与插件塔" /><small>×{count}</small></span>
                {/each}
                {#if beacon.modules.length > 1}<small>+{beacon.modules.length - 1}种</small>{/if}
              {/each}
              {#if beacons.length > 1}<small>+{beacons.length - 1}组</small>{/if}
              {#if !moduleGroups.length && !beacons.length}<span class="preview-empty">＋ 插件 / 插件塔</span>{/if}
              <span class="disclosure">▾</span>
            </button>
          {/snippet}
          <ModuleEditor {entry} {actions} onPickModule={(slot) => onPick("module", slot)} onPickBeacon={(beacon) => onPick("beacon", beacon)}
            onPickBeaconModule={(beacon, module) => onPick("beacon-module", beacon, module)} {onAddBeacon} />
        </SecondaryMenu>
      {/if}
      {#if hasSettings}
        <SecondaryMenu title={`${kindText}设置`} onOpenChange={(open) => { menuChanged("settings", open); invalidHeat = false; }}>
          {#snippet trigger(toggle, open)}
            <button class="settings-button" onclick={toggle} aria-expanded={open} aria-haspopup="dialog" title="编辑机制参数">
              {#if entry.mechanic.fuel}<Icon type={entry.mechanic.fuel.kind === "fluid" ? "fluid" : "item"}
                name={entry.mechanic.fuel.kind === "fluid" ? entry.mechanic.fuel.fluid : entry.mechanic.fuel.item.id} size={20} />
              {/if}
              {(kind === "reactor" || kind === "fusion-reactor") ? `相邻 ${entry.mechanic.neighbours ?? neighbourEstimate}` : kind === "item-launch" ? launchLabel : "参数"} ▾
            </button>
          {/snippet}

          {#if fuel || canPickFuel}
            <div class="setting-line"><span>燃料</span>
              <button class="btn" disabled={!canPickFuel} onclick={onPickFuel}>{fuelLabel(fuel)}</button>
              {#if fuel}<button class="btn ghost" onclick={() => resetFuel(null)}>恢复自动</button>{/if}
              {#if fuel && !canPickFuel && detail !== undefined}
                <span class="sub">已保留原配置，当前设备或目录没有可选的燃料入口。</span>
              {/if}
            </div>
          {/if}
          {#if detail === null && (hasInputTemperature || readsFuelTemperature)}
            <span class="sub">没有设备原型，温度按草稿编辑。</span>
          {/if}
            {#if hasInputTemperature || ["tile-extract", "reactor", "fusion-reactor", "solar"].includes(kind)}
            <div class="row2">
              {#if kind === "generator" || kind === "boiler"}
                <button class="icon-btn" class:empty={!fluidName} aria-label={`流体：${fluidLabel || "未选择"} · 点击更换`} onclick={() => onPick("fluid")}>
                  <HoverIcon type="fluid" name={fluidName || "fluid"} size={24} detailKind={fluidName ? "fluid" : undefined} hint={fluidName ? "点击更换流体" : undefined} />
                </button>
                <span class="sub">{fluidLabel || "选择流体"}</span>
              {/if}
              {#if hasInputTemperature}
                {@const plasma = kind === "fusion-generator"}
                {@render fluidTemperature(
                  plasma ? "输入温度" : "温度", entry.mechanic.temperature,
                  plasma ? "等离子体输入温度（留空使用原型默认温度）" : "输入流体温度（留空使用默认值）",
                  input => ({input}),
                  "默认", plasma ? "聚变发电机输入温度" : undefined,
                )}
                {#if kind === "boiler" && (detail === null || detail?.boiler_mode === "heat-fluid-inside")}
                  {@render fluidTemperature("输出温度", entry.mechanic.output_temperature,
                    "连续加热的输出温度（留空使用设备和流体共同允许的最高温度）",
                    output => ({output}), "最高")}
                {/if}
              {:else if kind === "tile-extract"}
                <button class="icon-btn" class:empty={!machineName} aria-label={`抽水机：${machineLabel || "未选择"} · 点击更换`} onclick={() => onPick("offshore-pump")}>
                  <HoverIcon type="entity" name={machineName || "offshore-pump"} size={24} quality={machineQuality} />
                </button>
                <span class="sub">{machineLabel || "选择抽水机"}</span>
                <button class="btn ghost" title="更换抽水机" onclick={() => onPick("offshore-pump")}>更换</button>
              {:else if (kind === "reactor" || kind === "fusion-reactor")}
                <label class="sub temp" title="相邻反应堆数量；留空继承项目估计">
                  相邻
                  <input
                    type="number"
                    min="0"
                    max="255"
                    step="1"
                    aria-label="反应堆邻居数"
                    placeholder={`项目估计 ${neighbourEstimate}`}
                    value={entry.mechanic.neighbours ?? ""}
                    onfocus={focusNumber}
                    oninput={event => event.currentTarget.setCustomValidity(
                      underflowed(event.currentTarget) ? "相邻数必须为 0–255 的整数，或留空继承项目估计" : "")}
                    onchange={event => saveNumber(event.currentTarget, () => entry.mechanic.neighbours,
                      (commands, n) => commands.setNeighbours(entry.id, n))}
                  />
                </label>
              {:else if kind === "solar"}
                {#if !solarContinuous}<button
                  class="icon-btn"
                  class:empty={!entry.mechanic.accumulator?.id}
                  aria-label={entry.mechanic.accumulator?.id
                    ? `蓄电器：${runtime.localizedName("entity", entry.mechanic.accumulator.id)} · 点击更换`
                    : "选择蓄电器"}
                  onclick={() => onPick("accumulator")}
                >
                  <HoverIcon
                    type="entity"
                    name={entry.mechanic.accumulator?.id || "accumulator"}
                    size={24}
                    detailKind={entry.mechanic.accumulator?.id ? "accumulator" : undefined}
                    quality={entry.mechanic.accumulator?.quality}
                    hint={entry.mechanic.accumulator?.id ? "点击更换蓄电器" : undefined}
                  />
                </button>
                <span class="sub">
                  {entry.mechanic.accumulator?.id
                    ? runtime.localizedName("entity", entry.mechanic.accumulator.id)
                    : "选择蓄电器"}
                </span>{/if}
                {#if solarBalanceInfo}
                  <span class="sub solar-balance" title={`峰值 ${compactNumber(solarBalanceInfo.peak_power)} J/s · 周期 ${solarBalanceInfo.cycle_seconds}s`}>
                    {#if solarContinuous}
                      持续发电 {compactNumber(solarBalanceInfo.average_power)} W · 无需蓄电器
                    {:else}
                      平均 {compactNumber(solarBalanceInfo.average_power)} W
                      · 储能 {compactNumber(solarBalanceInfo.surplus_per_cycle)} J
                      · 建议 {solarBalanceInfo.recommended_accumulators?.toFixed(2) ?? "—"} 蓄电器/面板
                    {/if}
                  </span>
                {/if}
              {/if}

              <span class="spacer"></span>
            </div>
            {/if}

            {#if kind === "boiler" && heatFloor != null}
              <div class="setting-line">
                <label class="sub temp heat-grade">
                  供热温度（℃）
                  <input
                    type="number" step="any" placeholder="满负荷"
                    value={entry.mechanic.heat_temperature ?? ""}
                    aria-invalid={invalidHeat}
                    onfocus={focusNumber}
                    oninput={(event) => validateHeat(event.currentTarget)}
                    onchange={(event) => {
                      const field = event.currentTarget;
                      if (!validateHeat(field)) return;
                      return saveNumber(field, () => entry.mechanic.heat_temperature,
                        (commands, heat) => commands.setTemperature(entry.id, {heat}));
                    }}
                  />
                </label>
                {#if invalidHeat}
                  <span class="sub heat-error" role="alert">需高于 {heatFloor} ℃，或留空使用满负荷。</span>
                {:else}
                  <span class="sub">高于 {heatFloor} ℃ 才能供热，温差不足时降载。</span>
                {/if}
              </div>
            {/if}

            {#if fluidFuel && readsFuelTemperature}
              <div class="setting-line">
                {@render fluidTemperature("燃料温度", fluidFuel.temperature,
                  detail?.burns_fluid ? "锁定燃料入口温度（留空接受整个温区）" : "供能流体温度（留空使用默认温度）",
                  fuel => ({fuel}))}
                {#if detail?.burns_fluid}
                  <span class="sub">清空温度可接受整个燃料入口温区，热值不随温度改变。</span>
                {:else if detail && fluidFuel.temperature == null}
                  <span class="sub">请输入高于流体默认温度的值，默认温度无法供热。</span>
                {/if}
              </div>
            {:else if fluidFuel?.temperature != null && detail !== undefined}
              <div class="setting-line">
                <span class="sub">保留的温度 {fluidFuel.temperature} ℃ 未用于当前燃料。</span>
              </div>
            {/if}
            {#if kind === "item-launch"}
              <div class="row2b">
                <span>自动选井</span>
                {#each ["weight", "slots"] as mode}
                  <button class="btn" class:on={launch === mode} aria-pressed={launch === mode}
                    onclick={() => launch !== mode && actions.commands.setLaunch(entry.id, mode === "weight" ? "weight" : "slots").catch(() => {})}
                  >{mode === "weight" ? "按重量" : "按堆叠槽位"}</button>
                {/each}
              </div>
              <div class="row2b">
                <span>指定发射井</span>
                {#await actions.launchSilos(entry.id)}
                  <span class="sub">正在读取发射井…</span>
                {:then options}
                  {#each options.names as name}
                    <button class="btn" class:on={chosenSilo === name} aria-pressed={chosenSilo === name} title={name}
                      onclick={() => chosenSilo !== name && options.choose(name).catch(() => {})}>{siloLabel(name)}</button>
                  {:else}
                    <span class="sub">没有能装载此物品的发射井</span>
                  {/each}
                {:catch problem}
                  <span class="sub">无法读取发射井 · {String(problem)}</span>
                {/await}
              </div>
            {/if}
        </SecondaryMenu>
      {/if}
    </div>
    <div class="metadata">
      {#if entry.enabled && solution}
        <span
          class="amount mono"
          class:trace-amount={solution.amount < 0.01}
          title={`用量 ${solution.amount} · 单位成本 ${solution.cost} · 总成本 ${solution.amount * solution.cost}`}
        >
          <strong>{compactNumber(solution.amount)}</strong> {amountUnit}
          <span class="cost">总成本 {compactNumber(solution.amount * solution.cost)}</span>
        </span>
      {:else}<span class="unsolved">{entry.enabled ? "未求解" : "已停用"} · 单位流量</span>{/if}
      <div class="actions">
        <button type="button" class="enabled" role="switch" aria-checked={entry.enabled}
          aria-label={entry.enabled ? "停用机制" : "启用机制"} title={entry.enabled ? "已启用，点击停用" : "已停用，点击启用"} onclick={onToggleEnabled}>
          <span></span>
        </button>
        <QuickMenu label={`更多机制操作 · ${primaryLabel || kindText}`} actions={moreActions} captureOnOpen onOpenChange={(open) => menus.actions = open} />
      </div>
    </div>
  </div>

<style>
  .identity {
    container: editor / inline-size;
    min-width: 0;
    display: grid;
    grid-template-rows: 16px minmax(24px, 1fr) 26px;
    gap: 2px;
    padding: 4px 10px;
  }
  .title-row {
    display: flex;
    align-items: center;
    gap: 6px;
    min-width: 0;
    overflow: hidden;
  }
  .primary-title {
    flex: 1 1 auto;
    min-width: 0;
    overflow: hidden;
    text-overflow: ellipsis;
    white-space: nowrap;
    color: var(--text);
    font-size: 13px;
    font-weight: 650;
    line-height: 1.25;
  }
  .configuration, .metadata { display: flex; align-items: center; gap: 5px; min-width: 0; overflow: hidden; }
  .configuration :global(.location-picker) { width: 28px; height: 28px; padding: 2px; overflow: hidden; }
  .primary, .machine-button { flex: 0 0 auto; width: 28px; height: 28px; }
  .kind-label {
    flex: 0 0 auto;
    color: var(--muted);
    max-width: 45%;
    overflow: hidden;
    text-overflow: ellipsis;
    font-size: 11px;
    white-space: nowrap;
  }
  .actions { display: flex; align-items: center; flex: 0 0 auto; gap: 1px; margin-left: auto; }
  .enabled {
    display: grid;
    place-items: center;
    width: 34px;
    height: 26px;
    padding: 0;
    border: 0;
    border-radius: var(--radius-sm);
    background: transparent;
    cursor: pointer;
  }
  .enabled:hover { background: var(--accent-dim); }
  .enabled span {
    display: flex;
    align-items: center;
    width: 26px;
    height: 14px;
    padding: 2px;
    border-radius: 8px;
    background: var(--muted);
  }
  .enabled span::before {
    content: "";
    width: 10px;
    height: 10px;
    border-radius: 50%;
    background: var(--panel);
  }
  .enabled[aria-checked="true"] span { background: var(--accent); justify-content: flex-end; }
  @container editor (max-width: 295px) {
    .cost { display: none; }
  }
  .amount {
    flex: 1 1 auto;
    min-width: 0;
    overflow: hidden;
    text-overflow: ellipsis;
    white-space: nowrap;
    color: var(--text);
    font-size: 11px;
    line-height: 1.1;
    font-variant-numeric: tabular-nums;
  }
  .amount strong { font-size: 13px; font-weight: 700; color: var(--text); }
  .amount.trace-amount { color: var(--muted); opacity: 0.72; }
  .amount.trace-amount strong { font-weight: 500; color: var(--muted); }
  .cost { color: var(--muted); font-size: 11px; margin-left: 6px; }
  .unsolved { flex: 1 1 auto; min-width: 0; overflow: hidden; text-overflow: ellipsis; white-space: nowrap; color: var(--faint); font-size: 11px; }
  .config-preview, .settings-button {
    display: flex;
    align-items: center;
    min-width: 0;
    max-width: 100%;
    gap: 4px;
    padding: 1px 5px;
    height: 26px;
    border: 1px solid var(--line);
    border-radius: var(--radius-sm);
    color: var(--muted);
    background: var(--input-bg);
    cursor: pointer;
    font-size: 11px;
    transition: border-color var(--transition-fast, 120ms cubic-bezier(0.22, 1, 0.36, 1)),
      color var(--transition-fast, 120ms cubic-bezier(0.22, 1, 0.36, 1)),
      background-color var(--transition-fast, 120ms cubic-bezier(0.22, 1, 0.36, 1));
  }
  .config-preview:hover, .settings-button:hover {
    border-color: var(--line-strong);
    color: var(--text);
    background: var(--card-hover);
  }
  .config-preview { flex: 0 1 auto; overflow: hidden; }
  @container editor (max-width: 278px) {
    .config-preview .tower-module { display: none; }
  }
  @container editor (max-width: 220px) {
    .config-preview .preview-item:nth-of-type(n+3) { display: none; }
  }
  .preview-empty { min-width: 0; overflow: hidden; text-overflow: ellipsis; white-space: nowrap; }
  .preview-item { display: inline-flex; align-items: center; gap: 1px; flex: 0 0 auto; }
  .preview-item small { font-family: var(--mono); font-variant-numeric: tabular-nums; font-size: 11px; }
  .settings-button { flex: 0 1 auto; min-width: 0; overflow: hidden; text-overflow: ellipsis; white-space: nowrap; }
  .disclosure { margin-left: auto; }
  .row2, .row2b, .setting-line { display: flex; align-items: center; flex-wrap: wrap; gap: 8px; margin: 4px 0 8px; }
  .sub { color: var(--muted); font-size: 11px; }
  .temp { display: inline-flex; gap: 5px; align-items: center; }
  .temp input {
    width: 72px;
    min-height: 28px;
    padding: 0 6px;
    color: var(--text);
    background: var(--input-bg);
    border: 1px solid var(--line-strong);
    border-radius: var(--radius-sm);
    font-family: var(--mono);
    font-variant-numeric: tabular-nums;
    font-size: 11px;
    text-align: right;
    transition: border-color var(--transition-fast, 120ms cubic-bezier(0.22, 1, 0.36, 1));
  }
  .heat-grade input { width: 110px; }
  .heat-error { color: var(--danger); }
  .temp input:invalid { border-color: var(--danger); }
  .temp input:focus {
    border-color: var(--accent);
    outline: none;
    box-shadow: 0 0 0 1px var(--accent);
  }
  .solar-balance { line-height: 1.6; font-variant-numeric: tabular-nums; }
  .spacer { flex: 1; }
  .identity.off { opacity: .65; }
  @media (max-width: 600px) { .identity { padding-inline: 6px; } }
</style>
