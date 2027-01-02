<script lang="ts">
  import type { MechanicActions, Replacement } from "$lib/mechanics/actions";
  import { productionMenu } from "$lib/mechanics/editor";
  import { factorioService } from "$lib/runtime/games.svelte";
  import { runtime } from "$lib/runtime/store.svelte";
  import type { Mechanic } from "$lib/runtime/types";
  import ProcessChoices from "./ProcessChoices.svelte";

  let { actions, replacing, close }: {
    actions: MechanicActions; replacing?: Replacement; close: () => void;
  } = $props();
  let draft = $state(false);
  const blank = $derived(draft || !runtime.catalogIndex);
  const groups = $derived(productionMenu(blank, runtime.catalogIndex?.process_menu,
    factorioService("processes").providers));
  let process = $state.raw<{kind: Mechanic["type"]; source: number | null}>();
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
        {#each group.items as option}
          {#if option.source !== undefined}
            {@const source = option.source}
            {@const expanded = process?.source === source}
            <button aria-expanded={expanded} title={option.description}
              onclick={() => process = expanded ? undefined : {kind: option.kind, source}}>
              {option.label} · {option.count} 项 {expanded ? "▴" : "▾"}
            </button>
          {:else}
            <button onclick={() => {
                close();
                void actions.create(option.kind, blank, replacing);
              }}>{option.label}</button>
          {/if}
        {/each}
      </div>
      {#if process && group.items.some(option => option.source === process?.source)}
        {#key process}
          <ProcessChoices {actions} kind={process.kind} initial={process.source} {replacing} {close} />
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
