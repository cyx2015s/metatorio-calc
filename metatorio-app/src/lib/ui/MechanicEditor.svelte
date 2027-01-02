<script lang="ts">
  import ProductionMenu from "./ProductionMenu.svelte";
  import ProcessChoices from "./ProcessChoices.svelte";
  import { processIcon } from "$lib/mechanics/processes";
  import LocationIcon from "./LocationIcon.svelte";
  import LocationPicker from "./LocationPicker.svelte";
  import { iconTypeForKind } from "./icon-types";
  // 行内配置与编辑动作；流展开由宿主负责。
  import { runtime, type EditGuard } from "$lib/runtime/store.svelte.ts";
  import { untrack } from 'svelte';
  import HoverIcon from "./HoverIcon.svelte";
  import Icon from "./Icon.svelte";
  import SecondaryMenu from "./SecondaryMenu.svelte";
  import QuickMenu from "./QuickMenu.svelte";
  import { groupModules } from "../mechanics/inventory";
  import ModuleEditor from "./ModuleEditor.svelte";
  import { machineKind, mechanicKindLabels, mechanicPlace, mechanicPrimary, mechanicTitle, mechanicUnit } from "$lib/mechanics/presentation";
  import { shipmentRate } from "$lib/mechanics/item-route";
  import { compactNumber } from "$lib/format";
  import { underflowed } from "./input";
  import { beginEdit, continueEdit, editGuard, sameEdit } from "./edit-guard";
  import type { MechanicActions, MechanicPickKind, Replacement } from "$lib/mechanics/actions";
  import { controls, selected } from "$lib/mechanics/editor";
  import type { TemperatureEdit_Serialize as TemperatureEdit } from "$lib/runtime/bindings";
  import type { DispatchResult, Location, MechanicEntry, MechanicSolution, EditorFacts } from "$lib/runtime/types";



  let {
    entry,
    solution = null,
    actions,
    onInteractionChange,
    onRevealInNetwork,
  }: {
    entry: MechanicEntry;
    solution?: Pick<MechanicSolution, "amount" | "cost"> | null;
    actions: MechanicActions;
    onInteractionChange?: (active: boolean) => void;
    onRevealInNetwork?: (mechanicId: number) => void;
  } = $props();

  const project = $derived(actions.commands.scope.project);
  function setLocation(location: Location | undefined, expected: EditGuard) {
    actions.setLocation(entry.id, location, expected).catch(() => {});
  }
  const onPick = (kind: MechanicPickKind, a?: number, b?: number) => actions.pick(entry.id, kind, a, b);
  const onToggleEnabled = () => actions.commands.setMechanicEnabled(entry.id, !entry.enabled).catch(() => {});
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
    if (!entry.mechanic.accumulator) {
      solarBalanceInfo = null;
      return;
    }
    // 工厂或宇宙环境变化时同样需要使已显示的太阳能配平结果失效。
    void environmentKey; void runtime.flowRevision;
    void entry.location; void entry.mechanic.machine; void entry.mechanic.accumulator;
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
  // Only a resolved operating point can make the cell slot dormant.
  // A selected surface may be a ground override. Keep drafts editable.
  const solarContinuous = $derived(!!solarBalanceInfo?.continuous_daylight);

  const primary = $derived(mechanicPrimary(entry.mechanic, runtime.processes));
  const primaryName = $derived(primary.name);
  const panel = $derived(entry.mechanic.process && actions.processEditor?.(entry.mechanic.process));
  const mode = $derived(entry.mechanic.process && runtime.processes.lookup(entry.mechanic.process));
  const route = $derived(mode?.route);
  const host = $derived(entry.location ?? runtime.defaultLocation);
  let machineName = $derived(entry.mechanic.machine?.id ?? "");

  // An equipment lookup is shared across visible rows. A fixed process
  // consumes an entire selection and never opens an unrelated machine picker.
  const needsInlets = $derived(entry.mechanic.fuel !== undefined || entry.mechanic.input !== undefined
    || entry.mechanic.heat !== undefined || entry.mechanic.output !== undefined);
  const prototypeKey = $derived(runtime.prototypeKey);
  let menus = $state({ replace: false, process: false, modules: false, settings: false, actions: false });
  // Undefined is a pending lookup. Null is a draft without a matching
  // prototype, where the same saved roles remain editable as in native.
  let detail = $state.raw<EditorFacts | null>();
  const fuel = $derived(entry.mechanic.fuel);
  const fluidFuel = $derived(fuel?.kind === "fluid" ? fuel : null);
  const fields = $derived(controls(entry.mechanic, detail, solarContinuous));
  const heatFloor = $derived(fields.heat);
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
    if (!needsInlets || !machineName) {
      detail = null;
      return;
    }
    const source = prototypeKey;
    const layout = kind, id = machineName, fluid = entry.mechanic.fluid;
    let alive = true;
    untrack(() => runtime.getDeviceFacts(layout, id, fluid)).then(result => {
      if (alive && source === prototypeKey) detail = result;
    });
    return () => {
      alive = false;
    };
  });
  const primaryQuality = $derived(primary.quality);
  // 本地化显示名（无翻译回退内部 id）
  let primaryLabel = $derived(mechanicTitle(primary, (k,n) => runtime.localizedName(k,n)));
  const neighbourEstimate = $derived(
    fields.neighbours
      ? (runtime.projectFor(actions.commands.scope)?.settings.reactor_neighbours?.[primaryName] ?? fields.defaultNeighbours)
      : undefined,
  );
  let machineLabel = $derived(machineName ? runtime.localizedName(machineKind(kind), machineName) : "");
  const fluidLabel = $derived(fields.workingFluid
    ? runtime.localizedName("fluid", fields.workingFluid) + (fields.inheritsFluid ? "（设备默认）" : "")
    : "");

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

  let replacing = $state.raw<Replacement>();
  function moreActions(openMenu: () => void) {
    const reveal = onRevealInNetwork, id = entry.id;
    const scope = actions.commands.scope;
    const expected = runtime.captureEdit(scope.project);
    const source = {entry, title: displayTitle, expected};
    const commands = runtime.mechanicCommands(scope, expected);
    return [
      ...(reveal ? [{ label: "在网络定位", run: () => reveal(id) }] : []),
      { label: "更换类型…", run: () => {
        actions.cancelPending();
        replacing = source;
        openMenu();
      } },
      { label: "克隆机制", run: () => commands.cloneMechanic(id).catch(() => {}) },
      { label: "移除机制", run: () => commands.removeMechanic(id).catch(() => {}), danger: true },
    ];
  }

  function menuChanged(menu: "modules" | "settings" | "process", open: boolean) {
    if (!open && menus[menu]) actions.cancelPending(entry.id);
    menus[menu] = open;
  }
  $effect(() => { onInteractionChange?.(Object.values(menus).some(Boolean)); });
  let moduleGroups = $derived(groupModules(entry.mechanic.modules?.modules ?? []));
  let beacons = $derived(entry.mechanic.modules?.beacons ?? []);
  let beaconCount = $derived(beacons.reduce((sum, beacon) => sum + beacon.count, 0));
  $effect(() => {
    // Clearing an inactive fuel can remove the entire menu mid-interaction.
    if (!fields.settings && menus.settings) menuChanged("settings", false);
  });
  const amountUnit = $derived(mechanicUnit(entry.mechanic));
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
      <span class="kind-label" title={kindText}>{(primary.role !== "machine") && machineLabel ? machineLabel : kindText}</span>
    </div>
    <div class="configuration">
      {#if entry.mechanic.peer && route && !route.fixed}
        <LocationPicker {project} value={entry.location} partner={entry.mechanic.peer} follow label="机制地点" onChange={setLocation} />
        <span aria-hidden="true">{route.input.end === "host" ? "→" : "←"}</span>
        {#if host?.kind === "planet"}
          <LocationPicker {project} value={entry.mechanic.peer} partner={host} label="货运平台"
            onChange={(peer: Location, expected: EditGuard) => runtime.mechanicCommands(actions.commands.scope, expected)
              .setPeer(entry.id, peer).catch(() => {})} />
        {/if}
      {:else if entry.mechanic.peer}
        <span class="sub">{mechanicPlace(entry.mechanic, host, (k,n) => runtime.localizedName(k,n), runtime.processes)}</span>
      {:else if mode?.required_site}
        <LocationIcon location={mode.required_site} />
      {:else}
        <LocationPicker {project} value={entry.location} label="机制地点" onChange={setLocation} />
      {/if}
      {#each fields.pickers as picker, index (picker.role)}
        {#if picker.role === "process"}
          <SecondaryMenu title="选择生产方式" onOpenChange={(open) => menuChanged("process", open)}>
            {#snippet trigger(toggle, open)}
              {@const icon = processIcon(mode, entry.mechanic.machine)}
              <button class="icon-btn primary" aria-label="更换生产方式" aria-haspopup="dialog" aria-expanded={open} onclick={toggle}>
                {#if icon}
                  <HoverIcon type={iconTypeForKind(icon.kind)} name={icon.name} size={24} quality={icon.quality} hint="点击更换生产方式" />
                {:else}
                  <span title="更换生产方式">选</span>
                {/if}
              </button>
            {/snippet}
            {#snippet children(close)}
              <ProcessChoices {actions} {kind} editing={entry} {close} />
            {/snippet}
          </SecondaryMenu>
          {#if panel}
            <button class="settings-button" type="button" title={"编辑"+panel.label}
              aria-label={"编辑"+panel.label} aria-haspopup="dialog" onclick={panel.open}>编辑</button>
          {/if}
        {:else}
          {@const value = selected(entry.mechanic, picker.role)}
          {@const name = picker.role === "fluid" ? fields.workingFluid : typeof value === "string" ? value : value?.id}
          {@const quality = typeof value === "object" ? value.quality : undefined}
          {@const unused = picker.role === "accumulator" && fields.accumulator === "unused"}
          {@const label = unused ? picker.title + '（持续日照，不参与配平）'
            : index === 0 ? '更换' + kindText + '：' + (primaryLabel || '未设置')
            : picker.role === "item" && entry.mechanic.process ? "更换运输物品：" + (name ? runtime.localizedName("item", name) : "未选择")
            : picker.role === "tile" ? '更换地格：' + (name ? runtime.localizedName("tile", name) || name : '未选择')
            : picker.role === "machine" ? '更换机器：' + (machineLabel || '未选择')
            : picker.role === "fluid" ? '更换流体：' + (fluidLabel || '未选择')
            : picker.role === "accumulator" ? "更换蓄电器" : picker.title}
          <button class="icon-btn" class:unused class:primary={index === 0} class:machine-button={index > 0 && picker.role === "machine"}
            data-component={picker.role} aria-label={label} onclick={() => onPick(picker.role)}>
            <HoverIcon type={iconTypeForKind(picker.catalog)} name={name || "+"} {quality}
              size={24} detailKind={name ? picker.catalog : undefined} hint={name ? label : undefined} />
            {#if unused}<small>未生效</small>{/if}
          </button>
        {/if}
      {/each}
      {#if fields.convertedFuel}
        <span class="sub" title="使用对应类别的燃料转换机制供能">燃料 · {detail?.burner_fuel_categories.join(" / ")}</span>
      {:else if fields.pending && entry.mechanic.fluid !== undefined && !fields.fluid}
        <span class="sub">等待设备原型</span>
      {/if}
      {#if fields.modules}
        <SecondaryMenu title="插件与插件塔" onOpenChange={(open) => menuChanged("modules", open)}>
          {#snippet trigger(toggle, open)}
            {@const previewSummary = `编辑插件与插件塔：${entry.mechanic.modules?.modules.length ?? 0} 个机器插件，${beaconCount} 座塔（${beacons.length} 组配置）`}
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
            onPickBeaconModule={(beacon, module) => onPick("beacon-module", beacon, module)} />
        </SecondaryMenu>
      {/if}
      {#if fields.settings}
        <SecondaryMenu title={`${kindText}设置`} onOpenChange={(open) => { menuChanged("settings", open); invalidHeat = false; }}>
          {#snippet trigger(toggle, open)}
            <button class="settings-button" onclick={toggle} aria-expanded={open} aria-haspopup="dialog" title="编辑机制参数">
              {#if entry.mechanic.fuel}<Icon type={entry.mechanic.fuel.kind === "fluid" ? "fluid" : "item"}
                name={entry.mechanic.fuel.kind === "fluid" ? entry.mechanic.fuel.fluid : entry.mechanic.fuel.item.id} size={20} />
              {/if}
              {fields.neighbours ? `相邻 ${entry.mechanic.neighbours ?? neighbourEstimate}` : fields.launch ? launchLabel : "参数"} ▾
            </button>
          {/snippet}

          {#if fuel || fields.acceptsFuel}
            <div class="setting-line"><span>燃料</span>
              <button class="btn" disabled={!fields.acceptsFuel} onclick={onPickFuel}>{fuelLabel(fuel)}</button>
              {#if fuel}<button class="btn ghost" onclick={() => resetFuel(null)}>恢复自动</button>{/if}
              {#if fuel && !fields.acceptsFuel && detail !== undefined}
                <span class="sub">已保留原配置，当前设备或目录没有可选的燃料入口。</span>
              {/if}
            </div>
          {/if}
          {#if detail === null && (fields.input || fields.fuelTemperature)}
            <span class="sub">没有设备原型，温度按草稿编辑。</span>
          {/if}
          {#if fields.input || fields.output || fields.neighbours || fields.accumulator}
            <div class="row2">
              {#if fields.fluid && entry.mechanic.machine}
                <span class="sub">工质 · {fluidLabel || "未选择"}</span>
              {/if}
              {#if fields.input}
                {@const fixedFluid = !fields.fluid}
                {@const working = fields.working}
                {#if working}
                  <span class="sub">入口 {working.grades[0]}–{working.grades[1]} ℃{#if working.separate != null} · 固定出口 {working.separate} ℃{/if}</span>
                {:else if fields.workingError}
                  <span class="sub">{fields.workingError}</span>
                {/if}
                {@render fluidTemperature(
                  fixedFluid ? "输入温度" : "温度", entry.mechanic.input,
                  working?.default_input === null ? "留空接受整个入口温区" : "输入流体温度（留空使用默认值）",
                  input => ({input}),
                  working ? String(working.default_input ?? "全温区") : "默认",
                  fixedFluid ? kindText + "输入温度" : undefined,
                )}
              {/if}
              {#if fields.output}
                {@render fluidTemperature("输出温度", entry.mechanic.output,
                  "连续加热的输出温度（留空使用设备和流体共同允许的最高温度）",
                  output => ({output}), "最高")}
              {/if}
              {#if fields.neighbours}
                <label class="sub temp" title="相邻反应堆数量，留空继承当前工厂的估计">
                  相邻
                  <input
                    type="number"
                    min="0"
                    max="255"
                    step="1"
                    aria-label="反应堆邻居数"
                    placeholder={`继承 ${neighbourEstimate}`}
                    value={entry.mechanic.neighbours ?? ""}
                    onfocus={focusNumber}
                    oninput={event => event.currentTarget.setCustomValidity(
                      underflowed(event.currentTarget) ? "相邻数必须为 0–255 的整数，或留空继承工厂设置" : "")}
                    onchange={event => saveNumber(event.currentTarget, () => entry.mechanic.neighbours,
                      (commands, n) => commands.setNeighbours(entry.id, n))}
                  />
                </label>
              {/if}
              {#if fields.accumulator}
                {@const id = entry.mechanic.accumulator?.id}
                <span class="sub">
                  蓄电器 · {id ? runtime.localizedName("entity", id) || id : "未设置"}
                  {#if fields.accumulator === "unused"}
                    · 持续日照下不参与配平{id ? "，保留的品质仍计入品质上限" : ""}
                  {/if}
                </span>
                {#if solarBalanceInfo}
                  <span class="sub solar-balance" title={`峰值 ${compactNumber(solarBalanceInfo.peak_power)} J/s · 周期 ${solarBalanceInfo.cycle_seconds}s`}>
                    {#if fields.accumulator === "unused"}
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

            {#if heatFloor != null}
              <div class="setting-line">
                <label class="sub temp heat-grade">
                  供热温度（℃）
                  <input
                    type="number" step="any" placeholder="满负荷"
                    value={entry.mechanic.heat ?? ""}
                    aria-invalid={invalidHeat}
                    onfocus={focusNumber}
                    oninput={(event) => validateHeat(event.currentTarget)}
                    onchange={(event) => {
                      const field = event.currentTarget;
                      if (!validateHeat(field)) return;
                      return saveNumber(field, () => entry.mechanic.heat,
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

            {#if fluidFuel && fields.fuelTemperature}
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
            {#if fields.launch}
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
        {@const shipment = shipmentRate(entry.mechanic, solution.amount, runtime.processes)}
        {@const total = solution.amount == null || solution.cost == null ? null : solution.amount * solution.cost}
        <span
          class="amount mono"
          class:trace-amount={solution.amount != null && solution.amount < 0.01}
          title={`用量 ${solution.amount ?? "—"} · 单位成本 ${solution.cost ?? "—"} · 总成本 ${total ?? "—"}`}
        >
          <strong>{compactNumber(solution.amount)}</strong> {amountUnit}
          {#if shipment != null} · 名义运量 {compactNumber(shipment)} 件/s{/if}
          <span class="cost">总成本 {compactNumber(total)}</span>
        </span>
      {:else}<span class="unsolved">{entry.enabled ? "未求解" : "已停用"} · 单位流量</span>{/if}
      <div class="actions">
        <button type="button" class="enabled" role="switch" aria-checked={entry.enabled}
          aria-label={entry.enabled ? "停用机制" : "启用机制"} title={entry.enabled ? "已启用，点击停用" : "已停用，点击启用"} onclick={onToggleEnabled}>
          <span></span>
        </button>
        <SecondaryMenu title="更换机制类型" onOpenChange={open => {
          menus.replace = open;
          if (!open) replacing = undefined;
        }}>
          {#snippet trigger(toggle, expanded)}
            <QuickMenu label={`更多机制操作 · ${primaryLabel || kindText}`} actions={() => moreActions(toggle)}
              captureOnOpen onOpenChange={open => {
                menus.actions = open;
                if (open && expanded) toggle();
              }} />
          {/snippet}
          {#snippet children(close)}
            {#if replacing}<ProductionMenu {actions} {replacing} {close} />{/if}
          {/snippet}
        </SecondaryMenu>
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
  .configuration :global(.menu-anchor:has(.location-picker)) { min-width: 28px; max-width: 36%; }
  .configuration :global(.location-picker) { height: 28px; padding: 2px; overflow: hidden; }
  .primary, .machine-button { flex: 0 0 auto; width: 28px; height: 28px; }
  .icon-btn.unused { width: auto; gap: 3px; padding-right: 4px; border: 1px dashed var(--line-strong); }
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
