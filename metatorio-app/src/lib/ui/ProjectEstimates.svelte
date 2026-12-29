<script lang="ts">
  import { runtime, type EditGuard } from "$lib/runtime/store.svelte.ts";
  import type { ProjectDocument, OrbitalTransportCosts } from "$lib/runtime/types";
  import Selector from "./Selector.svelte";
  import RichText from "./RichText.svelte";
  import { diagnosticFrom } from "$lib/diagnostic";
  import { DEFAULT_ORBITAL_TRANSPORT_COSTS, type DirectSetting } from "$lib/runtime/project-settings";
  import { underflowed } from "./input";
  import { beginEdit, continueEdit, editGuard, sameEdit } from "./edit-guard";

  let { project }: { project: ProjectDocument } = $props();
  let pending = $state(false);
  let error = $state("");
  let picking = $state.raw<EditGuard | null>(null);
  let transportCosts = $derived({ ...DEFAULT_ORBITAL_TRANSPORT_COSTS, ...project.settings.orbital_transport_costs });
  const costs: { key: keyof OrbitalTransportCosts; label: string; unit: string }[] = [
    { key: "rocket_export_per_kg", label: "火箭出口成本", unit: "每 kg 物品" },
    { key: "orbital_drop_per_stack", label: "轨道投送成本", unit: "每组物品" },
    { key: "orbital_drop_spoil_penalty", label: "变质额外成本系数", unit: "除以有效变质时间（tick）" },
    { key: "item_flow_penalty_per_sec", label: "本地物品流量费率", unit: "每 1 件/秒的成本" },
  ];

  async function save(action: DirectSetting, expected = runtime.captureEdit(project.id)) {
    if (pending) return;
    pending = true;
    error = "";
    try {
      return await runtime.setValue(action, expected);
    } catch (cause) {
      error = diagnosticFrom(cause).message;
    } finally {
      pending = false;
    }
  }

  async function changeNumber(input: HTMLInputElement, read: () => number | null, action: (n: number) => DirectSetting) {
    if (!input.isConnected) return;
    const maximum = input.max ? Number(input.max) : Infinity;
    const value = input.valueAsNumber;
    if (!Number.isFinite(value) || underflowed(input) || value < 0 || value > maximum || (maximum === 255 && !Number.isInteger(value))) {
      error = maximum === 255 ? "邻接数量必须是 0–255 的整数。" : "成本必须是有限的非负数。";
      input.value = String(read() ?? "");
      return;
    }
    const raw = input.value;
    const expected = editGuard(input, project.id);
    const receipt = await save(action(value), expected);
    if (!sameEdit(input, expected, raw)) return;
    if (receipt) continueEdit(input, expected, raw, receipt);
    input.value = String(read() ?? "");
  }

  function neighbours(name: string, value: number | null): DirectSetting {
    const current = project.settings.reactor_neighbours;
    const estimates = value === null ? { ...current } : { ...current, [name]: value };
    if (value === null) delete estimates[name];
    return { field: "reactor_neighbours", value: estimates };
  }
</script>

<section class="panel" aria-label="项目估算设置">
  <div class="section-head"><span>反应堆与成本估算</span><span class="count">{runtime.settingsOwner.target ? "本厂估算" : "项目默认"}</span></div>
  <fieldset disabled={pending}>
    <legend>反应堆邻接数量</legend>
    <p class="muted">按原型设置，裂变与聚变共用；未覆盖时为 3。单个机制显式指定的邻接数量优先。</p>
    {#each Object.entries(project.settings.reactor_neighbours ?? {}) as [name, value] (name)}
      <div class="estimate-row">
        <span><RichText text={runtime.richName("entity", name)} /></span>
        <input type="number" min="0" max="255" step="1" value={value}
          aria-label={`邻接数量：${name}`}
          onfocus={event => beginEdit(event.currentTarget, project.id)}
          onchange={event => changeNumber(event.currentTarget, () => project.settings.reactor_neighbours[name] ?? 3,
            next => neighbours(name, next))} />
        <button class="icon-btn danger" aria-label={`恢复默认邻接数量：${name}`}
          title="移除覆盖，恢复默认值 3" onclick={() => save(neighbours(name, null))}>×</button>
      </div>
    {:else}
      <p class="muted">所有反应堆使用默认估算。</p>
    {/each}
    <button class="btn block" disabled={!runtime.hasGameData}
      onclick={() => (picking = runtime.captureEdit(project.id))}>添加反应堆估算…</button>
    {#if Object.keys(project.settings.reactor_neighbours ?? {}).length}
      <button class="btn block" onclick={() => save({ field: "reactor_neighbours", value: {} })}>恢复全部默认邻接数量</button>
    {/if}
  </fieldset>
  <fieldset disabled={pending}>
    <legend>轨道运输与本地物品流量</legend>
    <p class="muted">成本影响方案选优，与显示时间刻度无关。轨道运输成本仅用于宇宙工厂。</p>
    {#each costs as { key, label, unit } (key)}
      <label class="field">
        <span>{label}</span>
        <input type="number" min="0" step="any" value={transportCosts[key]} aria-label={label}
          aria-describedby={key === "item_flow_penalty_per_sec" ? "item-flow-cost-hint" : undefined}
          onfocus={event => beginEdit(event.currentTarget, project.id)}
          onchange={event => changeNumber(event.currentTarget, () => transportCosts[key],
            next => ({ field: "orbital_transport_costs", value: { ...transportCosts, [key]: next } }))} />
        <span class="muted">{unit}</span>
      </label>
    {/each}
    <p class="muted" id="item-flow-cost-hint">普通工厂与宇宙工厂都按本地活动的物品输入与输出之和（件/秒）计费，包括采矿、种植和手动或自动供给的物品燃料。返还物进出各计一次。跨地点运输、外供和目标不计入此项。费率默认为 0，不限制单机速度。</p>
  </fieldset>
  {#if pending}<p role="status">正在保存…</p>{/if}
  {#if error}<p role="alert">{error}</p>{/if}
</section>

{#if picking}
  {@const expected = picking}
  <Selector kind="reactor" title="选择反应堆" respectAccessibility={false} projectDefaults={runtime.settingsOwner.target == null}
    kindOptions={[{ kind: "reactor", label: "裂变反应堆" }, { kind: "fusion-reactor", label: "聚变反应堆" }]}
    onSelect={(name) => {
      if (!Object.hasOwn(project.settings.reactor_neighbours ?? {}, name)) void save(neighbours(name, 3), expected);
    }} onClose={() => (picking = null)} />
{/if}

<style>
  .panel {
    min-width: 0;
    padding: 14px 16px;
    background: transparent;
    border: 0;
    border-bottom: 0;
    border-radius: 0;
    box-shadow: none;
  }
  .section-head {
    display: flex;
    align-items: center;
    justify-content: space-between;
    gap: 8px;
    margin: 0 0 6px;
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
  fieldset {
    border: 0;
    padding: 0;
    margin: 12px 0 0;
    min-width: 0;
  }
  legend {
    display: block;
    width: 100%;
    padding: 10px 0 4px;
    margin: 0;
    border-top: 1px solid var(--line);
    color: var(--faint);
    font-size: 9px;
    font-weight: 700;
    letter-spacing: 0.1em;
    text-transform: uppercase;
  }
  fieldset > p.muted {
    margin: 0 0 8px;
    font-size: 10.5px;
    line-height: 1.5;
  }
  .estimate-row {
    min-width: 0;
    min-height: 32px;
    display: flex;
    gap: 7px;
    align-items: center;
    padding: 3px 6px;
    border: 1px solid transparent;
    border-radius: var(--radius-sm);
    transition: background var(--transition-fast), border-color var(--transition-fast);
  }
  .estimate-row:hover,
  .estimate-row:focus-within {
    background: var(--card-hover);
    border-color: var(--line);
  }
  .estimate-row > span {
    flex: 1;
    min-width: 0;
    font-size: 11.5px;
    overflow-wrap: anywhere;
  }
  .estimate-row input {
    width: 68px;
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
  .estimate-row input:focus {
    border-color: var(--accent);
    outline: none;
    box-shadow: 0 0 0 1px var(--accent);
  }
  .field {
    margin-top: 10px;
  }
  .field > span:first-child {
    color: var(--faint);
    font-size: 9px;
    font-weight: 700;
    letter-spacing: 0.1em;
    text-transform: uppercase;
  }
  .field > .muted {
    font-size: 10px;
  }
  .btn.block {
    margin-top: 8px;
  }
  [role="status"] {
    margin: 8px 0 0;
    color: var(--muted);
    font-size: 10.5px;
  }
  [role="alert"] {
    margin: 8px 0 0;
    padding: 6px 8px;
    color: var(--danger);
    background: var(--danger-dim);
    border: 1px solid var(--danger-line);
    border-radius: var(--radius-sm);
    font-size: 11px;
    overflow-wrap: anywhere;
  }
</style>
