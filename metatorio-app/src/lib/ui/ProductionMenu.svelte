<script lang="ts">
  import type { MechanicActions, Replacement } from "$lib/mechanics/actions";
  import { quickFilters, type QuickFilter } from "$lib/mechanics/process-picker";
  import { mechKindGroups } from "$lib/mechanics/editor";
  import { runtime } from "$lib/runtime/store.svelte";
  import type { Mechanic } from "$lib/runtime/types";
  import ProcessChoices from "./ProcessChoices.svelte";

  let { actions, replacing, close }: {
    actions: MechanicActions; replacing?: Replacement; close: () => void;
  } = $props();
  let draft = $state(false);
  const blank = $derived(draft || !runtime.catalogIndex);
  const groups = $derived(mechKindGroups.map(({label, items}) => ({
    label, items: items.filter(option =>
      (!blank || option.required_selection == null) &&
      (option.selectors[0].role !== "process" || (runtime.catalogIndex?.process_menu?.count ?? 0) > 0))
  })).filter(group => group.items.length));
  const shortcuts = $derived(quickFilters(runtime.catalogIndex?.process_menu));
  let process = $state.raw<{kind: Mechanic["type"]; filter?: QuickFilter}>();
</script>

<div class="mech-add-menu">
  {#if replacing}
    <span class="summary">将替换「{replacing.title}」。保留排序、启用状态和行号，确认前不会修改工程。</span>
  {/if}
  {#if runtime.catalogIndex}
    <label><input type="checkbox" bind:checked={draft} onchange={() => process = undefined} />
      {replacing ? "替换为空白草稿" : "添加空白草稿"}</label>
  {:else}
    <span class="summary">没有加载游戏数据。只能选择允许空白草稿的类型。</span>
  {/if}
  {#each groups as group (group.label)}
    <div class="mech-add-group">
      <div class="menu-label">{group.label}</div>
      <div class="mech-add-grid">
        {#each group.items as option (option.kind)}
          {#if option.selectors[0].role === "process"}
            {@const expanded = process?.kind === option.kind}
            <button aria-expanded={expanded}
              onclick={() => process = expanded ? undefined : {kind: option.kind}}>
              {option.label} · {(runtime.catalogIndex?.process_menu?.count ?? 0)} 项 {expanded ? "▴" : "▾"}
            </button>
            {#each shortcuts as filter}
              <button title="筛选生产方式" onclick={() => process = {kind: option.kind, filter}}>
                {filter.choice.text} ▸
              </button>
            {/each}
          {:else}
            <button onclick={() => {
                close();
                void actions.create(option.kind, blank, replacing);
              }}>{option.label}</button>
          {/if}
        {/each}
      </div>
      {#if process && group.items.some(option => option.kind === process?.kind)}
        {#key process}
          <ProcessChoices {actions} kind={process.kind} initial={process.filter} {replacing} {close} />
        {/key}
      {/if}
    </div>
  {/each}
</div>

<style>
  .mech-add-menu { display: grid; gap: 8px; }
  .summary, label { padding: 4px 9px; font-size: 12px; }
  .summary { color: var(--muted); overflow-wrap: anywhere; }
  label { display: flex; gap: 6px; align-items: center; cursor: pointer; }
  .mech-add-group + .mech-add-group { padding-top: 6px; border-top: 1px solid var(--line); }
  .mech-add-grid { display: grid; grid-template-columns: repeat(auto-fit, minmax(116px, 1fr)); gap: 2px; }
  .menu-label { padding: 6px 9px 4px; color: var(--faint); font-size: 11px; font-weight: 700; }
  button {
    width: 100%; min-height: 30px; display: flex; align-items: center; justify-content: space-between;
    gap: 8px; padding: 6px 9px; color: var(--text); background: transparent; border: none;
    border-radius: var(--radius-sm); font-size: 11.5px; text-align: left; cursor: pointer;
  }
  button:hover:enabled, button[aria-expanded="true"] { background: var(--card-hover); }
  button:disabled { color: var(--faint); cursor: not-allowed; }
</style>
