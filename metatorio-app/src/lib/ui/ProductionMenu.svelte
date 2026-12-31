<script lang="ts">
  import type { MechanicActions, Replacement } from "$lib/mechanics/actions";
  import { mechKindGroups, placementIssue } from "$lib/mechanics/editor";
  import { locationKey, locationLabel } from "$lib/mechanics/located";
  import { cargoPartner } from "$lib/mechanics/locations";
  import { DEFAULT_ORBITAL_TRANSPORT_COSTS } from "$lib/runtime/project-settings";
  import { runtime } from "$lib/runtime/store.svelte";
  import type { Mechanic } from "$lib/runtime/types";
  import ProcessChoices from "./ProcessChoices.svelte";

  let { actions, replacing, close }: {
    actions: MechanicActions; replacing?: Replacement; close: () => void;
  } = $props();
  const site = $derived((replacing ? replacing.entry.location : runtime.locations.entries) ?? runtime.defaultLocation);
  const grounds = $derived(runtime.selectableSites.filter(p => p.kind === "planet"));
  let ground = $derived(grounds.find(p => locationKey(p) === locationKey(site)));
  const platforms = $derived(ground ? runtime.selectableSites.filter(p => ground && cargoPartner(p, ground)) : []);
  let platform = $derived(platforms.find(p => locationKey(p) === locationKey(replacing?.entry.mechanic.platform)) ?? platforms[0]);
  let draft = $state(false);
  const blank = $derived(draft || !runtime.catalogIndex);
  const groups = $derived(mechKindGroups.map(({label, items}) => ({
    label, items: items.filter(option =>
      (!blank || option.required_selection == null) &&
      (option.selectors[0].role !== "process" || (runtime.catalogIndex?.process_menu?.count ?? 0) > 0))
  })).filter(group => group.items.length));
  let process = $state.raw<ReturnType<MechanicActions["beginProcess"]>>();

  function cargoHint(kind: Mechanic["type"]) {
    const issue = placementIssue(kind, ground);
    if (issue) return issue;
    const costs = runtime.selectedProject?.settings.orbital_transport_costs;
    const defaults = DEFAULT_ORBITAL_TRANSPORT_COSTS;
    return kind === "rocket-export"
      ? `从本行星发往太空，消耗物品与火箭载荷。每件成本为重量（kg）× ${costs?.rocket_export_per_kg ?? defaults.rocket_export_per_kg}`
      : `从太空投送到本行星。每件成本为 ${costs?.orbital_drop_per_stack ?? defaults.orbital_drop_per_stack} ÷ 堆叠数量，变质物品另加 ${costs?.orbital_drop_spoil_penalty ?? defaults.orbital_drop_spoil_penalty}`;
  }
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
      {#if group.items.some(item => item.cargo)}
        <label>货运地面
          <select bind:value={ground}>
            <option value={undefined} disabled>请选择星球或地面站点</option>
            {#each grounds as option (locationKey(option))}
              <option value={option}>{locationLabel(option, (k,n) => runtime.localizedName(k,n))}</option>
            {/each}
          </select>
        </label>
      {/if}
      {#if platforms.length && group.items.some(item => item.cargo)}
        <label>货运平台
          <select bind:value={platform}>
            {#each platforms as option (locationKey(option))}
              <option value={option}>{locationLabel(option, (k,n) => runtime.localizedName(k,n))}</option>
            {/each}
          </select>
        </label>
      {/if}
      <div class="mech-add-grid">
        {#each group.items as option (option.kind)}
          {#if option.selectors[0].role === "process"}
            {@const expanded = process?.kind === option.kind}
            <button aria-expanded={expanded}
              onclick={() => process = expanded ? undefined : actions.beginProcess(option.kind, replacing)}>
              {option.label} · {(runtime.catalogIndex?.process_menu?.count ?? 0)} 项 {expanded ? "▴" : "▾"}
            </button>
          {:else}
            <button disabled={!!placementIssue(option.kind, ground)}
              title={option.cargo ? cargoHint(option.kind) : undefined}
              onclick={() => {
                close();
                void actions.create(option.kind, blank, replacing, option.cargo ? ground : undefined, option.cargo ? platform : undefined);
              }}>{option.label}</button>
          {/if}
        {/each}
      </div>
      {#if process && group.items.some(option => option.kind === process?.kind)}
        <ProcessChoices scope={actions.commands.scope} create={process} {close} />
      {/if}
    </div>
  {/each}
</div>

<style>
  .mech-add-menu { display: grid; gap: 8px; }
  .summary, label { padding: 4px 9px; font-size: 12px; }
  .summary { color: var(--muted); overflow-wrap: anywhere; }
  label { display: flex; gap: 6px; align-items: center; cursor: pointer; }
  select { flex: 1; min-width: 0; }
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
