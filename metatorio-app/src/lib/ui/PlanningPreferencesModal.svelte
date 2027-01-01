<script lang="ts">
  import type { OpenSelectorFn } from "./Selector.svelte";
  import { untrack } from "svelte";
  import { planningToggles, toggleSetting, type DirectSetting } from "$lib/runtime/project-settings";
  import { runtime } from "$lib/runtime/store.svelte.ts";
  import type {
    AutoBeaconPlan, BeaconConfig, BeaconLayoutStrategy, IdWithQuality, ModuleAction, PlanningAction, ProjectDocument,
  } from "$lib/runtime/types";
  import { diagnosticFrom } from "$lib/diagnostic";
  import { publishedValue, underflowed } from "./input";
  import { beginEdit, commitToggle, continueEdit, editGuard, sameEdit, type EditControl } from "./edit-guard";
  import HoverIcon from "$lib/ui/HoverIcon.svelte";
  import Icon from "$lib/ui/Icon.svelte";
  import RichText from "$lib/ui/RichText.svelte";
  import SettingsScope from "./SettingsScope.svelte";
  import ProcessFilters from "./ProcessFilters.svelte";
  import OrbitalLinks from "./OrbitalLinks.svelte";
  import { createBackdropClose, focusDialog } from "$lib/ui/modal-backdrop";

  let {
    prefsOpen = $bindable(false),
    project,
    onOpenSelector,
    onNotice,
  }: {
    prefsOpen: boolean;
    project: ProjectDocument | null;
    onOpenSelector: OpenSelectorFn;
    onNotice: (message: string, tone: "warn") => void;
  } = $props();

  let planning = $derived(project?.planning ?? null);
  const projectDefaults = $derived(runtime.settingsOwner.target == null);
  const localCount = $derived(runtime.selectedScope?.overrides?.some(o => o.field === "alternative_count"));
  const prefsBackdrop = createBackdropClose(() => (prefsOpen = false));

  // 每个控件独立提交。对话框只固定项目，不能让第一次成功编辑使其余字段失效。
  const owner = $derived(prefsOpen ? untrack(() => project?.id) : undefined);
  const selection = $derived(prefsOpen ? untrack(() => runtime.selectedAddress) : undefined);
  $effect(() => {
    if (prefsOpen && (owner !== project?.id || selection !== runtime.selectedAddress)) {
      prefsOpen = false;
      onNotice("当前项目或工厂已切换，请重新打开规划偏好。", "warn");
    }
  });

  function capture() {
    return owner == null ? null : runtime.captureEdit(owner);
  }

  type Edit = PlanningAction | DirectSetting;
  async function submit(action: Edit, expected = capture()) {
    if (!expected || !prefsOpen || expected.project !== runtime.selectedProjectId || selection !== runtime.selectedAddress) {
      onNotice("原项目的规划偏好已关闭，请重新选择。", "warn");
      return false;
    }
    try {
      return await (typeof action === "object" && "field" in action
        ? runtime.setValue(action, expected)
        : runtime.setSetting({ planning: action }, expected));
    } catch (error) {
      onNotice(diagnosticFrom(error).message, "warn");
      return false;
    }
  }

  function choose(kind: "entity" | "module" | "beacon", title: string, action: (id: IdWithQuality) => PlanningAction) {
    const expected = capture();
    onOpenSelector({
      kind, title, projectDefaults,
      allowedChoices: kind === "entity" ? runtime.catalogIndex?.ranked_machines ?? [] : undefined,
      onSelect: (id, quality) => void submit(action({ id, quality }), expected),
    });
  }

  function towerAction(index: number, action: ModuleAction): PlanningAction {
    return { "enumerated-beacon-module": { beacon: index, action } };
  }

  // 保留同一方案中的其他塔。品质、策略、槽数和插件兼容性由 Rust 一次性校验。
  function replaceTower(index: number, plan: AutoBeaconPlan, row: number, edit: (tower: BeaconConfig) => void) {
    const config = $state.snapshot(plan.module_config);
    edit(config.beacons[row]);
    return towerAction(index, { "replace-config": { config } });
  }

  function chooseTower(index: number, plan: AutoBeaconPlan, row?: number) {
    choose("beacon", "选择枚举插件塔", beacon => row == null
      ? towerAction(index, { "add-beacon": { beacon } })
      : replaceTower(index, plan, row, tower => { tower.beacon = beacon; }));
  }

  function begin(input: EditControl) {
    if (owner != null) beginEdit(input, owner);
  }

  async function commit(input: EditControl, read: () => number | string | null, action: Edit) {
    const raw = input.value;
    const expected = owner == null ? null : editGuard(input, owner);
    const receipt = await submit(action, expected);
    if (receipt && expected) {
      continueEdit(input, expected, raw, receipt);
    } else if (expected && sameEdit(input, expected, raw)) {
      input.value = String(read() ?? "");
    }
  }

  function numberChanged(input: HTMLInputElement, read: () => number | null, build: (n: number) => Edit) {
    const value = input.valueAsNumber;
    const valid = input.step === "any" ? value > 0 : Number.isSafeInteger(value);
    if (!valid || !Number.isFinite(value) || underflowed(input) || !input.validity.valid) {
      input.value = String(read() ?? "");
      onNotice(input.title, "warn");
      return;
    }
    void commit(input, read, build(value));
  }

  function changeAlternatives(input: HTMLInputElement) {
    if (!planning || !input.isConnected) return;
    // A number input may expose a malformed draft as "". Only an actual
    // blank should remove the limit, so validate the original text here.
    const raw = input.value.trim();
    const value = raw === "" ? null : Number(raw);
    const read = () => planning?.alternative_count ?? null;
    if (value !== null && (!/^\d+$/.test(raw) || !Number.isSafeInteger(value) || value <= 0)) {
      input.value = String(read() ?? "");
      onNotice("备选机型数请填写正整数，留空表示不限。", "warn");
      return;
    }
    input.value = String(value ?? "");
    void commit(input, read, { field: "alternative_count", value });
  }
</script>

{#if prefsOpen && planning}
  <!-- z-index 低于选择器（40），从弹窗内打开选择器时选择器叠在上层 -->
  <div class="backdrop low" role="button" tabindex="0" {...prefsBackdrop}>
    <div class="prefs-modal" role="dialog" aria-modal="true" aria-label="规划偏好" use:focusDialog>
      <div class="mini-title">规划偏好</div>
      <SettingsScope compact />
      {#key runtime.settingsOwner}
      {#each planningToggles as { field, label, toggle } (field)}
        <div class="surface-setting">
          <label>
            <input type="checkbox" checked={planning[field] ?? false}
              disabled={runtime.busy || runtime.autoPlanning}
              onchange={e => commitToggle(e.currentTarget, () => planning?.[field] ?? false,
                next => submit(toggleSetting(field, next)))} />
            {label}
          </label>
          {#if toggle.help}<p>{toggle.help}</p>{/if}
        </div>
      {/each}
      <div class="field">
        <label for="alt-count">
          每项操作的备选机型数
          {#if !projectDefaults} · {localCount ? "本地覆盖" : "跟随项目"}{/if}
        </label>
        <input
          id="alt-count"
          class="num"
          type="text"
          inputmode="numeric"
          autocomplete="off"
          placeholder="不限机型"
          aria-describedby="alt-count-help"
          use:publishedValue={planning.alternative_count}
          onfocus={event => begin(event.currentTarget)}
          onchange={event => changeAlternatives(event.currentTarget)}
          onkeydown={event => { if (event.key === "Enter" && !event.isComposing) event.currentTarget.blur(); }}
        />
        <p id="alt-count-help">
          留空不限机型。填写正整数后，自动补选至该数量。符合条件的机器偏好全部保留并计入名额。
          {#if !projectDefaults}清空会将本厂设为不限。要跟随项目，请在「管理继承」中恢复。{/if}
        </p>
      </div>

      <ProcessFilters saved={planning.process_filters ?? []}
        commit={(value, expected) => submit({ field: "process_filters", value }, expected)} />

      {#if project}
        <OrbitalLinks project={project.id} saved={planning.orbital_links ?? null}
          commit={(value, expected) => submit({ field: "orbital_links", value }, expected)} />
      {/if}

      <div class="prefs-section">
        <div class="prefs-title">机器偏好（同机型不同品质各自参选，只占一个名额）</div>
        <div class="prefs-list">
          {#each planning.machine_preferences as pref, i (i)}
            <div class="prefs-item">
              <HoverIcon {projectDefaults} type="entity" name={pref.id} size={22} detailKind="entity" quality={pref.quality} />
              <span class="prefs-name"><RichText text={runtime.richName("entity", pref.id)} /></span>
              <button
                class="btn ghost"
                title="移除"
                onclick={() => submit({ "remove-machine-preference": { machine: pref } })}
              >×</button>
            </div>
          {:else}
            <span class="muted">还没有机器偏好</span>
          {/each}
        </div>
        <button
          class="btn block"
          onclick={() => choose("entity", "添加机器偏好", machine => ({ "add-machine-preference": { machine } }))}
        >+ 添加机器</button>
      </div>

      <div class="prefs-section">
        <div class="prefs-title">枚举插件（自动规划参与组合的插件）</div>
        <div class="prefs-list">
          {#each planning.enumerate_modules as module, i (i)}
            <div class="prefs-item">
              <HoverIcon {projectDefaults} type="item" name={module.id} size={22} detailKind="module" quality={module.quality} />
              <span class="prefs-name"><RichText text={runtime.richName("module", module.id)} /></span>
              <button
                class="btn ghost"
                title="移除"
                onclick={() => submit({ "remove-enumerated-module": { module } })}
              >×</button>
            </div>
          {:else}
            <span class="muted">还没有枚举插件</span>
          {/each}
        </div>
        <button
          class="btn block"
          onclick={() => choose("module", "添加枚举插件", module => ({ "add-enumerated-module": { module } }))}
        >+ 添加插件</button>
        <button
          class="btn block"
          title="用每插件类别中最高 tier 的插件（工厂主品质）替换枚举列表"
          onclick={() => submit({ "use-best-modules": { quality: project?.settings.major_quality || "normal" } })}
        >使用最佳插件</button>
      </div>

      <div class="prefs-section">
        <div class="prefs-title">枚举插件塔（自动规划叠加的插件塔方案）</div>
        <div class="prefs-list">
          {#each planning.enumerate_beacons as plan, i (i)}
            {@const strategy = plan.strategy ?? "custom"}
            {@const automatic = strategy !== "custom"}
            {@const towers = plan.module_config.beacons}
            <div class="prefs-item column">
              <div class="prefs-row">
                <label class="me-num">
                  策略
                  <select
                    value={strategy}
                    onfocus={event => begin(event.currentTarget)}
                    onchange={event => commit(event.currentTarget, () => strategy, {
                      "set-enumerated-beacon-strategy": { beacon: i, strategy: event.currentTarget.value as BeaconLayoutStrategy },
                    })}
                  >
                    <option value="dual-column-sandwich">密排错位（按物流空间选单双侧）</option>
                    <option value="single-column-dense">单侧密排</option>
                    <option value="sparse-beacons-dense-machines">稀疏信标（每机 1 塔）</option>
                    <option value="custom">自定义（手填塔数和共享）</option>
                  </select>
                </label>
                <button class="btn ghost danger" title="移除整个方案" aria-label="移除整个方案"
                  onclick={() => submit({ "remove-enumerated-beacon": { beacon: i } })}>×</button>
              </div>
              {#if automatic && towers.length > 1}
                <div role="alert">自动布局只使用第一种插件塔。请选择自定义布局或移除多余的塔。</div>
              {/if}
              {#each towers as tower, bi (bi)}
                <div class="prefs-row">
                  <button class="icon-btn" aria-label="选择插件塔" onclick={() => chooseTower(i, plan, bi)}>
                    <HoverIcon {projectDefaults} type="entity" name={tower.beacon.id} size={24} detailKind="beacon"
                      quality={tower.beacon.quality} hint="点击更换插件塔" />
                  </button>
                  <span class="prefs-name">{runtime.localizedName("beacon", tower.beacon.id)}</span>
                  {#if towers.length > 1}
                    <button class="btn ghost danger" title="移除这种插件塔" aria-label="移除这种插件塔"
                      onclick={() => submit(towerAction(i, { "remove-beacon": { beacon: bi } }))}>×</button>
                  {/if}
                </div>
                <div class="prefs-row sub">
                  {#if !automatic}
                    <label class="me-num">
                      塔数
                      <input
                        type="number"
                        min="1"
                        value={tower.count}
                        title="插件塔数量必须是正整数"
                        onfocus={event => begin(event.currentTarget)}
                        onchange={event => numberChanged(event.currentTarget, () => tower.count,
                          value => replaceTower(i, plan, bi, b => { b.count = value; }))}
                      />
                    </label>
                    <label class="me-num">
                      共享
                      <input
                        type="number"
                        min="0"
                        step="any"
                        value={tower.share}
                        title="每座插件塔覆盖的机器数必须大于 0"
                        onfocus={event => begin(event.currentTarget)}
                        onchange={event => numberChanged(event.currentTarget, () => tower.share,
                          value => replaceTower(i, plan, bi, b => { b.share = value; }))}
                      />
                    </label>
                  {/if}
                  <button class="btn" title="添加塔内插件"
                    onclick={() => choose("module", "选择塔内插件", module =>
                      towerAction(i, { "add-beacon-module": { beacon: bi, module } }))}>+ 插件</button>
                </div>
                {#if tower.modules.length}
                  <div class="prefs-hint">
                    {#if automatic}
                      填入单座塔的插件数。每台机器覆盖的塔数与共享比例按几何布局计算。
                    {:else}
                      填入这种塔的插件总数。例如 10 座塔，每塔 2 槽，最多填 20 个。
                    {/if}
                  </div>
                  <div class="prefs-row wrap">
                    {#each tower.modules as [module, count], mi (mi)}
                      <span class="prefs-chip">
                        <HoverIcon {projectDefaults} type="item" name={module.id} size={16} detailKind="module" quality={module.quality} />
                        <input
                          class="chip-num"
                          type="number"
                          min="0"
                          value={count}
                          title="插件数量必须是不小于 0 的整数"
                          aria-label={runtime.localizedName("module", module.id) + " 数量"}
                          onfocus={event => begin(event.currentTarget)}
                          onchange={event => numberChanged(event.currentTarget, () => count,
                            value => replaceTower(i, plan, bi, b => { b.modules[mi][1] = value; }))}
                        />
                        <button
                          class="prefs-chip-x"
                          title="移除塔内插件"
                          onclick={() => submit(towerAction(i, { "remove-beacon-module": { beacon: bi, module: mi } }))}
                        >×</button>
                      </span>
                    {/each}
                  </div>
                {/if}
              {:else}
                <button class="btn" onclick={() => chooseTower(i, plan)}>
                  <Icon type="entity" name="beacon" size={24} title="选择插件塔" />
                  选择插件塔
                </button>
              {/each}
            </div>
          {:else}
            <span class="muted">还没有枚举插件塔</span>
          {/each}
        </div>
        <button
          class="btn block"
          onclick={() => choose("beacon", "添加枚举插件塔", beacon => ({ "add-enumerated-beacon-with-prototype": { beacon } }))}
        >+ 添加插件塔</button>
      </div>

      {/key}
      <div class="mini-actions">
        <button class="btn primary" onclick={() => (prefsOpen = false)}>完成</button>
      </div>
    </div>
  </div>
{/if}

<style>
  .surface-setting label { display: flex; align-items: center; gap: 7px; cursor: pointer; }
  .surface-setting input { accent-color: var(--accent); width: auto; }
  .surface-setting p, #alt-count-help { font-size: 12px; color: var(--muted); margin: 5px 0 10px; line-height: 1.55; }

  .backdrop {
    position: fixed;
    z-index: 50;
    inset: 0;
    display: grid;
    place-items: center;
    padding: 24px;
    background: var(--backdrop);
    backdrop-filter: blur(6px);
  }

  .backdrop.low {
    z-index: 30;
  }

  .prefs-modal {
    width: min(460px, 100%);
    max-height: min(720px, calc(100vh - 48px));
    display: grid;
    gap: 14px;
    padding: 18px;
    overflow-y: auto;
    background: var(--panel);
    border: 1px solid var(--line-strong);
    border-radius: var(--radius);
    box-shadow: var(--shadow-strong);
  }

  .prefs-section {
    display: grid;
    gap: 8px;
    padding-top: 12px;
    border-top: 1px solid var(--line);
  }

  .mini-title {
    display: flex;
    align-items: center;
    gap: 6px;
    padding-bottom: 10px;
    border-bottom: 1px solid var(--line);
    font-size: 13.5px;
    font-weight: 700;
    letter-spacing: 0.02em;
  }

  .mini-actions {
    display: flex;
    justify-content: flex-end;
    gap: 6px;
    padding-top: 12px;
    margin-top: 2px;
    border-top: 1px solid var(--line);
  }

  .prefs-list {
    display: grid;
    gap: 2px;
    min-width: 0;
  }

  .prefs-item {
    min-width: 0;
    display: flex;
    align-items: center;
    gap: 8px;
    padding: 3px 4px;
    border: 1px solid transparent;
    border-radius: var(--radius-sm);
    transition: background var(--transition-fast), border-color var(--transition-fast);
  }

  .prefs-item:hover {
    background: var(--card-hover);
    border-color: var(--line);
  }

  .prefs-item.column {
    flex-direction: column;
    align-items: stretch;
    gap: 6px;
    padding: 8px;
    border-color: var(--line);
    background: var(--input-bg);
  }

  .prefs-name {
    flex: 1 1 auto;
    min-width: 0;
    overflow: hidden;
    font-size: 11.5px;
    text-overflow: ellipsis;
    white-space: nowrap;
  }

  .prefs-row {
    display: flex;
    align-items: center;
    gap: 7px;
  }

  .prefs-row.sub,
  .prefs-row.wrap {
    flex-wrap: wrap;
  }

  .prefs-title {
    margin: 6px 0 2px;
    color: var(--faint);
    font-size: 9px;
    font-weight: 700;
    letter-spacing: 0.1em;
    text-transform: uppercase;
  }

  .prefs-hint {
    color: var(--faint);
    font-size: 9.5px;
    line-height: 1.45;
  }

  .prefs-chip {
    display: inline-flex;
    align-items: center;
    gap: 4px;
    padding: 1px 5px 1px 2px;
    background: var(--input-bg);
    border: 1px solid var(--line);
    border-radius: var(--radius-sm);
    font-size: 10px;
  }

  .prefs-chip-x {
    width: 20px;
    height: 20px;
    display: grid;
    place-items: center;
    padding: 0;
    color: var(--danger);
    background: transparent;
    border: none;
    border-radius: var(--radius-sm);
    font-size: 12px;
    line-height: 1;
    cursor: pointer;
  }

  .me-num input,
  .chip-num {
    min-height: 24px;
    padding: 0 5px;
    color: var(--text);
    background: var(--input-bg);
    border: 1px solid var(--line-strong);
    border-radius: var(--radius-sm);
    font-family: var(--mono);
    font-size: 10px;
    text-align: right;
    transition: border-color var(--transition-fast), box-shadow var(--transition-fast);
  }

  .me-num input:focus,
  .chip-num:focus {
    border-color: var(--accent);
    outline: none;
    box-shadow: 0 0 0 1px var(--accent);
  }

  .me-num {
    display: inline-flex;
    align-items: center;
    gap: 4px;
    color: var(--muted);
    font-size: 10px;
  }

  .me-num input {
    width: 52px;
  }

  .chip-num {
    width: 42px;
  }
</style>
