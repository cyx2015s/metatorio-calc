<script lang="ts">
  import { runtime } from "$lib/runtime/store.svelte.ts";
  import { settingLabels, toggles, toggleSetting } from "$lib/runtime/project-settings";
  import { effectiveQualityLimit } from "$lib/runtime/client";
  import {
    type LpSolver,
    type ProjectDocument,
    type SettingAction,
    type TimeScale,
  } from "$lib/runtime/types";
  import ProjectMilestones from "./ProjectMilestones.svelte";
  import ProjectConnections from "./ProjectConnections.svelte";
  import HoverIcon from "$lib/ui/HoverIcon.svelte";
  import RichText from "$lib/ui/RichText.svelte";
  import ProjectEstimates from "$lib/ui/ProjectEstimates.svelte";
  import SettingsScope from "./SettingsScope.svelte";
  import InspectionSettings from "./InspectionSettings.svelte";
  import { underflowed } from "./input";
  import type { OpenSelectorFn } from "$lib/ui/Selector.svelte";
  import { beginEdit, commitToggle, continueEdit, editGuard, sameEdit } from "./edit-guard";

  let {
    project,
    visible,
    onOpenSelector,
    onOpenPrefs,
    onNotice,
  }: {
    project: ProjectDocument | null;
    visible: boolean;
    onOpenSelector: OpenSelectorFn;
    onOpenPrefs: () => void;
    onNotice: (message: string, tone: "warn") => void;
  } = $props();

  let planning = $derived(project?.planning ?? null);
  const qualities = $derived(runtime.catalogIndex?.qualities ?? []);
  const local = $derived(runtime.settingsOwner.target != null);
  // Old documents can rely on a higher implicit quality ceiling. Only
  // Rust knows which references, including inherited ones, contribute.
  const limitQuery = $derived.by(() => {
    if (!visible || !project || project.settings.all_accessible) return null;
    void runtime.publicationVersion;
    void runtime.prototypeKey;
    return { expected: runtime.captureEdit(project.id), target: runtime.settingsOwner.target };
  });
  let resolved = $state.raw<{ query: NonNullable<typeof limitQuery>; value: string } | null>(null);
  const savedLimit = $derived(project?.settings.quality_limit);
  const missingLimit = $derived(savedLimit && !qualities.includes(savedLimit) ? savedLimit : null);
  const differentLimit = $derived(resolved && resolved.query === limitQuery
    && resolved.value !== (savedLimit ?? qualities[0] ?? "normal") ? resolved.value : null);
  $effect(() => {
    const query = limitQuery;
    if (!query) return;
    let active = true;
    void effectiveQualityLimit(query.expected, query.target).then(value => {
      if (active && query === limitQuery && value) resolved = { query, value };
    }).catch(() => {}); // A stale or offline read cannot establish an effective limit.
    return () => { active = false; };
  });
  const mining = $derived(project?.settings.mining_productivity);
  const miningPercent = $derived(100 * (mining !== 0 ? (mining ?? NaN) : (runtime.productivityInfo?.auto_mining ?? 0)));

  async function change(field: HTMLInputElement | HTMLSelectElement, read: () => string, action: SettingAction) {
    if (!project || !field.isConnected) return;
    const raw = field.value;
    if (field instanceof HTMLInputElement && (!Number.isFinite(field.valueAsNumber) || underflowed(field))) {
      onNotice("请输入有效数字。", "warn");
      field.value = read();
      return;
    }
    const expected = editGuard(field, project.id);
    const receipt = await runtime.setSetting(action, expected).catch(() => undefined);
    if (!sameEdit(field, expected, raw)) return;
    if (receipt) continueEdit(field, expected, raw, receipt);
    field.value = read();
  }

  function pickMajorQuality() {
    if (!project) return;
    const expected = runtime.captureEdit(project.id);
    onOpenSelector({
      kind: "quality",
      title: "选择主品质",
      onSelect: name => {
        if (runtime.selectedProjectId !== expected.project) {
          onNotice("项目已切换，请重新选择主品质。", "warn");
          return;
        }
        void runtime.setValue({ field: "major_quality", value: name }, expected).catch(() => {});
      },
    });
  }

  let qualityRequest = 0;
  async function changeLimit(field: HTMLSelectElement) {
    if (!project || !field.isConnected) return;
    const request = ++qualityRequest, raw = field.value, expected = editGuard(field, project.id);
    const receipt = await runtime.setValue({ field: "quality_limit", value: raw || null }, expected).catch(() => undefined);
    if (request !== qualityRequest || runtime.selectedProjectId !== expected.project) return;
    // The reducer can keep or partially lower the ceiling. A no-op receipt
    // keeps the previous snapshot, so Svelte may not write the value back.
    const actual = runtime.settingsProject?.settings.quality_limit ?? "";
    if (!sameEdit(field, expected, raw) && !sameEdit(field, expected, actual)) return;
    if (receipt) continueEdit(field, expected, field.value, receipt);
    field.value = actual;
    if (receipt && actual !== raw) {
      const name = runtime.localizedName("quality", actual || qualities[0] || "normal");
      onNotice(`实际品质上限为「${name}」。主品质、工厂配置或规划偏好可能需要更高品质。`, "warn");
    }
  }

  // 原型等级只用于提示。工程里的 level 是此科技效果的应用次数。
  const finiteResearch = $derived.by(() => {
    const ranges = new Map<string, { base: number; max: number }>();
    for (const entry of runtime.catalogIndex?.entries ?? []) {
      if (entry.kind !== "technology") continue;
      const { technology_base_level: base, technology_max_level: max } = entry;
      if (base > 0 && max != null && max >= base) ranges.set(entry.name, { base, max });
    }
    return ranges;
  });
</script>

{#if project}
  <section class="panel">
    <SettingsScope />
    <InspectionSettings />
  </section>
  {#if runtime.catalogIndex?.relations?.length || project.settings.connections?.length}
    <section class="panel">
      <div class="section-head">
        <span>{settingLabels.connections}</span>
        <span class="count">{!local ? "项目默认"
          : runtime.selectedScope?.overrides?.some(o => o.field === "connections") ? "本地覆盖" : "跟随项目"}</span>
      </div>
      {#key runtime.settingsOwner}
        <ProjectConnections {project} {onNotice} />
      {/key}
    </section>
  {/if}
  <section class="panel">
    <div class="section-head">
      <span>显示与精度</span>
      <span class="count">{local ? "当前工厂" : "项目默认"}</span>
    </div>
    <div class="field">
      <label for="time-scale">{settingLabels.time_scale}</label>
      <select
        id="time-scale"
        value={project.settings.time_scale}
        onfocus={event => beginEdit(event.currentTarget, project!.id)}
        onchange={event => change(event.currentTarget, () => project!.settings.time_scale,
          { "set-value": { field: "time_scale", value: event.currentTarget.value as TimeScale } })}
      >
        <option value="seconds">秒</option>
        <option value="minutes">分钟</option>
        <option value="hours">小时</option>
      </select>
    </div>
    <div class="field">
      <label for="major-quality">{settingLabels.major_quality}</label>
      <button
        id="major-quality"
        class="btn block"
        onclick={pickMajorQuality}
      >
        {runtime.localizedName("quality", project?.settings.major_quality || "normal")}
      </button>
    </div>
    <div class="field">
      <label for="lp-solver">{settingLabels.solver}</label>
      <select
        id="lp-solver"
        value={project.settings.solver}
        onfocus={event => beginEdit(event.currentTarget, project!.id)}
        onchange={event => change(event.currentTarget, () => project!.settings.solver,
          { "set-value": { field: "solver", value: event.currentTarget.value as LpSolver } })}
      >
        <option value="highs">HiGHS（推荐）</option>
        <option value="soplex">SoPlex</option>
        <option value="clarabel">Clarabel</option>
        <option value="microlp">microlp</option>
      </select>
      <span class="muted">切换后重新求解受影响的工厂。</span>
    </div>
    <div class="field">
      <label for="quality-limit">{settingLabels.quality_limit}（超出会自动提升）</label>
      <select
        id="quality-limit"
        aria-describedby={project.settings.all_accessible || differentLimit ? "quality-limit-hint" : undefined}
        value={project.settings.quality_limit ?? ""}
        onfocus={event => { if (project) beginEdit(event.currentTarget, project.id); }}
        onchange={event => void changeLimit(event.currentTarget)}
      >
        <option value="">{runtime.localizedName("quality", qualities[0] ?? "normal")}（默认）</option>
        {#if missingLimit}
          <option value={missingLimit}>{runtime.localizedName("quality", missingLimit)}</option>
        {/if}
        {#each qualities as q (q)}
          <option value={q}>{runtime.localizedName("quality", q)}</option>
        {/each}
      </select>
      {#if project.settings.all_accessible}
        <span id="quality-limit-hint" class="muted">当前可用全部品质。关闭「无视可达性」后，上限才会生效。</span>
      {:else if differentLimit}
        {@const name = runtime.localizedName("quality", differentLimit)}
        <span id="quality-limit-hint" class="muted">
          {#if missingLimit}当前数据中没有存档所选的品质，计算上限为「{name}」。
          {:else}已有引用将计算时的品质上限提升至「{name}」。{/if}存档设置未改动。
        </span>
      {/if}
      {#if local && !runtime.selectedScope?.overrides?.some(o => o.field === "quality_limit")}
        <span class="muted">本厂继承项目上限。使用更高品质可能提升共享上限。如需独立控制，请在「管理继承」中复制品质上限。</span>
      {/if}
    </div>
  </section>

  <section class="panel">
    <ProjectMilestones {project} {onOpenSelector} />
  </section>

  <section class="panel">
    <div class="section-head">
      <span>产能</span>
      <span class="count">配方 / 采矿 / 无限科技</span>
    </div>
    <label class="check" title={toggles.ignore_productivity.help}>
      <input
        type="checkbox"
        checked={project.settings.ignore_productivity}
        onchange={e => commitToggle(e.currentTarget, () => project!.settings.ignore_productivity,
          ignore => runtime.setValue(toggleSetting("ignore_productivity", ignore)))}
      />
      {settingLabels.ignore_productivity}
    </label>

    <div class="field">
      <span class="field-label">采矿产能加成</span>
      <div class="prefs-list">
        <div class="prefs-item {project.settings.mining_productivity !== 0 ? "user-specified" : "inferred"}">
          <span class="prefs-name">采矿</span>
          <input
            class="prod-input"
            type="number"
            step="0.1"
            min="0"
            title="采矿产出加成百分比；0 表示使用自动推断值"
            aria-label="采矿产能加成百分比"
            value={String(miningPercent)}
            onfocus={event => beginEdit(event.currentTarget, project!.id)}
            onchange={event => change(event.currentTarget, () => String(miningPercent),
              { "set-value": { field: "mining_productivity", value: event.currentTarget.valueAsNumber / 100 } })}
          />
          <span class="muted badge">{project.settings.mining_productivity !== 0 ? "用户" : "推断"}</span>
        </div>
      </div>
    </div>

    <div class="field">
      <span class="field-label">配方产能加成（%）</span>
      <div class="prefs-list">
        {#each runtime.productivityInfo?.recipes ?? [] as entry (entry.recipe)}
          <div class="prefs-item {entry.source === "user" ? "user-specified" : "inferred"}">
            <HoverIcon projectDefaults={!local} type="recipe" name={entry.recipe} size={22} detailKind="recipe" />
            <span class="prefs-name"><RichText text={runtime.richName("recipe", entry.recipe)} /></span>
            <input
              class="prod-input"
              type="number"
              min="0"
              title={`配方产能加成：${runtime.localizedName("recipe", entry.recipe)}（%）`}
              aria-label={`配方产能加成：${runtime.localizedName("recipe", entry.recipe)}`}
              value={String((entry.value ?? NaN) * 100)}
              onfocus={event => beginEdit(event.currentTarget, project!.id)}
              onchange={event => change(event.currentTarget, () => String((entry.value ?? NaN) * 100),
                { "set-recipe-productivity": { productivity: { recipe: entry.recipe, productivity: event.currentTarget.valueAsNumber / 100 } } })}
            />
            <span class="muted">%</span>
            {#if entry.source === "user"}
              <button
                class="icon-btn danger"
                title="移除该配方产能加成"
                aria-label="移除配方产能加成"
                onclick={() => runtime.removeRecipeProductivity(entry.recipe).catch(() => {})}
              >×</button>
            {:else}
              <span class="muted badge">推断</span>
            {/if}
          </div>
        {:else}
          <span class="muted">还没有配方产能加成</span>
        {/each}
      </div>
      <button
        class="btn block"
        title="选择配方并添加产能加成"
        onclick={() => {
          const expected = runtime.captureEdit(project!.id);
          onOpenSelector({
            kind: "recipe",
            title: "选择配方",
            onSelect: (name) => void runtime.setRecipeProductivity(name, 0.5, expected).catch(() => {}),
          });
        }}
      >+ 添加配方产能</button>
    </div>

    <div class="field">
      <span class="field-label">科技研究次数</span>
      <p class="planning-note">每研究一次计入一次产能加成。填 0 表示无贡献，移除后恢复自动推算。</p>
      <div class="prefs-list">
        {#each project.settings.infinite_levels as entry, i (entry.tech)}
          {@const range = finiteResearch.get(entry.tech)}
          <div class="prefs-item user-specified">
            <HoverIcon projectDefaults={!local} type="technology" name={entry.tech} size={22} detailKind="technology" />
            <span class="prefs-name"><RichText text={runtime.richName("technology", entry.tech)} /></span>
            <input
              class="prod-input"
              type="number"
              step="1"
              min="0"
              title={`研究次数：${runtime.localizedName("technology", entry.tech)}`}
              aria-label={`研究次数：${runtime.localizedName("technology", entry.tech)}`}
              aria-describedby={range ? `research-range-${i}` : undefined}
              value={String(entry.level)}
              onfocus={event => beginEdit(event.currentTarget, project!.id)}
              onchange={(event) => {
                const value = event.currentTarget.valueAsNumber;
                if (Number.isInteger(value) && value >= 0) {
                  void change(event.currentTarget, () => String(entry.level),
                    { "set-infinite-tech-level": { level: { tech: entry.tech, level: value } } });
                } else {
                  event.currentTarget.value = String(entry.level);
                  onNotice("研究次数必须是非负整数。", "warn");
                }
              }}
            />
            <span class="muted">次</span>
            <button
              class="icon-btn danger"
              title="移除研究次数"
              aria-label={`移除研究次数：${runtime.localizedName("technology", entry.tech)}`}
              onclick={() => runtime.removeInfiniteTechLevel(entry.tech).catch(() => {})}
            >×</button>
          </div>
          {#if range}
            {@const count = range.max - range.base + 1}
            <p class="planning-note" id={`research-range-${i}`}>
              原型等级 {range.base}–{range.max}，共 {count} 次。{entry.level > count ? "当前按超出原型范围的假设值计算。" : ""}
            </p>
          {/if}
        {:else}
          <span class="muted">还没有设置研究次数</span>
        {/each}
      </div>
      <button
        class="btn block"
        title="选择可多次研究的科技并设置研究次数"
        onclick={() => {
          const expected = runtime.captureEdit(project!.id);
          onOpenSelector({
            kind: "technology",
            title: "选择多级科技",
            respectAccessibility: true,
            multiLevelTechOnly: true,
            onSelect: (name) => {
              if (project?.settings.infinite_levels.some(t => t.tech === name)) {
                onNotice("已设置该科技的研究次数，请在列表中修改。", "warn");
                return;
              }
              void runtime.setInfiniteTechLevel(name, 1, expected).catch(() => {});
            },
          });
        }}
      >+ 添加研究次数</button>
    </div>
  </section>

  <section class="panel">
    <div class="section-head">
      <span>规划与插件</span>
      <span class="count">自动规划</span>
    </div>
    <div class="planning-summary">
      <div class="planning-stat" title="自动规划时优先选择的机器">
        <span>机器偏好</span>
        <strong>{planning?.machine_preferences.length ?? 0}</strong>
      </div>
      <div class="planning-stat" title="自动规划参与枚举的插件">
        <span>枚举插件</span>
        <strong>{planning?.enumerate_modules.length ?? 0}</strong>
      </div>
      <div class="planning-stat" title="自动规划叠加的插件塔方案">
        <span>枚举插件塔</span>
        <strong>{planning?.enumerate_beacons.length ?? 0}</strong>
      </div>
    </div>
    <p class="planning-note">
      {#if planning?.alternative_count == null}
        每项操作不限机型，所有符合条件的机型都可参选。
      {:else if planning.alternative_count > 0}
        每项操作自动补选至 {planning.alternative_count} 种机型，符合条件的偏好全部保留。
      {:else}
        原有备选机型数无效，请在规划偏好中填写正整数或清空。
      {/if}
      {planning?.preserve_existing_mechanics ? "保留已有机制，跳过原地点已停用的配置" : "重新选择机制，允许使用已停用的配置"}。{planning?.ignore_surface_conditions ? "忽略表面条件，结果可能无法在当地建造。" : "按当地表面条件筛选。"}
    </p>
    <button class="btn block" title="编辑机器偏好、备选机型数、枚举插件与插件塔" onclick={onOpenPrefs}>编辑规划偏好…</button>
  </section>
  {#key project.id}
    <ProjectEstimates {project} />
  {/key}
{:else}
  <div class="rail-empty">
    <strong>还没有选中的项目</strong>
    <span>在左上角「项目」菜单中新建或打开项目。</span>
  </div>
{/if}

<style>
  #quality-limit-hint { overflow-wrap: anywhere; }
  .panel {
    padding: 14px 16px;
    background: transparent;
    border: 0;
    border-bottom: 1px solid var(--line);
    border-radius: 0;
    box-shadow: none;
  }

  .panel > .section-head:first-child {
    margin-top: 0;
  }

  .panel > .field + .field {
    margin-top: 10px;
  }

  /* 配方/无限科技等“字段 + 整行动作按钮”的垂直间距。 */
  .field > .btn.block {
    margin-top: 7px;
  }

  .planning-summary {
    display: grid;
    grid-template-columns: repeat(3, minmax(0, 1fr));
    gap: 6px;
    margin: 9px 0 8px;
  }

  .planning-stat {
    min-width: 0;
    display: grid;
    gap: 2px;
    padding: 7px 8px;
    background: var(--panel-elev);
    border: 1px solid var(--line);
    border-radius: var(--radius-sm);
  }

  .planning-stat span {
    overflow: hidden;
    color: var(--faint);
    font-size: 9px;
    letter-spacing: 0.04em;
    text-overflow: ellipsis;
    white-space: nowrap;
  }

  .planning-stat strong {
    color: var(--text);
    font-family: var(--mono);
    font-size: 16px;
    font-weight: 600;
    line-height: 1.2;
  }

  .planning-note {
    margin: 0 0 8px;
    color: var(--muted);
    font-size: 10px;
    line-height: 1.5;
  }

  .rail-empty {
    display: grid;
    gap: 8px;
    margin: 16px;
    padding: 18px 16px;
    color: var(--muted);
    border: 1px dashed var(--line-strong);
    border-radius: var(--radius);
    font-size: 11.5px;
    line-height: 1.55;
  }

  .rail-empty strong {
    color: var(--text);
    font-size: 12px;
  }

  .section-head {
    display: flex;
    align-items: center;
    justify-content: space-between;
    gap: 8px;
    margin: 14px 0 6px;
    color: var(--faint);
    font-size: 9px;
    font-weight: 700;
    letter-spacing: 0.11em;
    text-transform: uppercase;
  }

  .section-head .count {
    font-family: var(--mono);
    font-weight: 500;
    letter-spacing: 0;
  }

  .prefs-list {
    display: grid;
    gap: 2px;
    min-width: 0;
  }

  .prefs-item {
    min-width: 0;
    min-height: 32px;
    display: flex;
    align-items: center;
    gap: 8px;
    padding: 3px 6px;
    border: 1px solid transparent;
    border-radius: var(--radius-sm);
    transition: background var(--transition-fast), border-color var(--transition-fast);
  }

  .prefs-item:hover,
  .prefs-item:focus-within {
    background: var(--card-hover);
    border-color: var(--line);
  }

  .prefs-item .icon-btn {
    min-width: 26px;
    min-height: 26px;
    opacity: 0.68;
  }

  .prefs-item:hover .icon-btn,
  .prefs-item:focus-within .icon-btn {
    opacity: 1;
  }

  .prefs-name {
    flex: 1 1 auto;
    min-width: 0;
    overflow: hidden;
    font-size: 11.5px;
    text-overflow: ellipsis;
    white-space: nowrap;
  }

  .prefs-item.inferred {
    border-style: dashed;
    border-color: var(--line-strong);
    background: color-mix(in srgb, var(--panel) 95%, var(--accent) 3%);
  }

  .prefs-item.user-specified {
    border-style: solid;
    border-color: var(--accent-line);
    background: var(--panel-elev);
  }

  .prod-input {
    width: 58px;
    min-height: 26px;
    padding: 0 6px;
    color: var(--text);
    background: var(--input-bg);
    border: 1px solid var(--line-strong);
    border-radius: var(--radius-sm);
    font-family: var(--mono);
    font-size: 10.5px;
    text-align: right;
    transition: border-color var(--transition-fast), box-shadow var(--transition-fast);
  }

  .prod-input:focus {
    border-color: var(--accent);
    outline: none;
    box-shadow: 0 0 0 1px var(--accent);
  }

  .badge {
    flex: 0 0 auto;
    max-width: 54px;
    padding: 1px 5px;
    overflow: hidden;
    color: var(--muted);
    background: var(--panel-elev);
    border: 1px solid var(--line);
    border-radius: 3px;
    font-size: 9px;
    letter-spacing: 0.04em;
    text-overflow: ellipsis;
    white-space: nowrap;
  }
</style>
