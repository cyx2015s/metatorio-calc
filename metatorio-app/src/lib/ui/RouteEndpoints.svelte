<script lang="ts">
  import { locationKey, locationLabel } from "$lib/mechanics/located";
  import { cargoPartner } from "$lib/mechanics/locations";
  import { missingHost, portLabel, routeLabel, type Endpoints, type ItemRoute } from "$lib/mechanics/item-route";
  import { DEFAULT_ORBITAL_TRANSPORT_COSTS } from "$lib/runtime/project-settings";
  import { runtime } from "$lib/runtime/store.svelte";
  import type { Location } from "$lib/runtime/types";

  let { route, ends, change, installed, locked, pending, inherit = true, disabled = false }: {
    route: ItemRoute;
    installed: boolean;
    ends: Endpoints;
    change: (ends: Endpoints) => void;
    locked?: ItemRoute["input"]["end"];
    pending?: ItemRoute["input"]["end"];
    inherit?: boolean;
    disabled?: boolean;
  } = $props();
  const name = (kind: string, id: string) => runtime.localizedName(kind, id);
  const label = (site: Location) => locationLabel(site, name);
  const ambient = $derived(runtime.defaultLocation);
  const invalid = $derived(pending === "host" || missingHost(route, ends, ambient));
  const host = $derived(invalid ? undefined : ends.location ?? ambient);
  const grounds = $derived(runtime.selectableSites.filter(p => cargoPartner(p, ends.peer)));
  const platforms = $derived(runtime.selectableSites.filter(p => p.kind === "space" && (!host || cargoPartner(p, host))));
  const charges = $derived.by(() => {
    const costs = {...DEFAULT_ORBITAL_TRANSPORT_COSTS, ...runtime.selectedProject?.settings.orbital_transport_costs};
    const { fixed, kilograms, stacks, spoilage } = route.charges;
    const charge = (weight: number | null, rate: number | null, rule: string) =>
      weight && (rate == null ? "项目费率无效" : (weight * rate) + rule);
    return [
      fixed && String(fixed),
      charge(kilograms, costs.rocket_export_per_kg, " × 重量（kg）"),
      charge(stacks, costs.orbital_drop_per_stack, " ÷ 堆叠数量"),
      charge(spoilage, costs.orbital_drop_spoil_penalty, " ÷ 有效变质时间（tick，仅变质物品）"),
    ].filter(Boolean).join(" + ");
  });
</script>

<div class="route">
  <strong>{routeLabel(route, host, pending === "peer" ? undefined : ends.peer, name)}</strong>
  {#if !route.fixed}
    {#if locked !== "host"}
      <label>货运地面
        <select {disabled} value={invalid ? "missing" : locationKey(ends.location)}
          onchange={e => change({...ends, location: grounds.find(p => locationKey(p) === e.currentTarget.value)})}>
          {#if invalid}<option value="missing" disabled>请选择星球或地面站点</option>{/if}
          {#if inherit && ambient && cargoPartner(ambient, ends.peer)}
            <option value="">跟随默认 · {label(ambient)}</option>
          {/if}
          {#each grounds as p (locationKey(p))}
            <option value={locationKey(p)}>{label(p)}</option>
          {/each}
        </select>
      </label>
    {/if}
    {#if locked !== "peer"}
      <label>货运平台
        <select {disabled} value={pending === "peer" ? "missing" : locationKey(ends.peer)} onchange={e => {
          const peer = platforms.find(p => locationKey(p) === e.currentTarget.value);
          if (peer) change({...ends, peer});
        }}>
          {#if pending === "peer"}<option value="missing" disabled>请选择平台</option>{/if}
          {#each platforms as p (locationKey(p))}
            <option value={locationKey(p)}>{label(p)}</option>
          {/each}
        </select>
      </label>
    {/if}
  {/if}
  <small>名义运量 · {route.rate} 件/s（{installed ? "每台" : "每单位活动"}）</small>
  {#if route.lift}<small>按整件重量占用运力 · {portLabel(route.lift, host, pending === "peer" ? undefined : ends.peer, name)}</small>{/if}
  {#if charges}<small>每件附加费用 · {charges}</small>{/if}
</div>

<style>
  .route { display: grid; gap: 5px; min-width: 0; font-size: 12px; overflow-wrap: anywhere; }
  label { display: flex; align-items: center; gap: 6px; }
  select { flex: 1; min-width: 0; font-size: inherit; }
  small { color: var(--muted); }
</style>
