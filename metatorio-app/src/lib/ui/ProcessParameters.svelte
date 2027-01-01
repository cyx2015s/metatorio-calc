<script lang="ts">
  import { untrack } from "svelte";
  import { runtime, type EditGuard } from "$lib/runtime/store.svelte";
  import type { ScopeAddress } from "$lib/runtime/scope";
  import type { Location, MechanicEntry } from "$lib/runtime/types";
  import { installationSite } from "$lib/mechanics/item-route";
  import { locationKey, locationLabel, placeKey } from "$lib/mechanics/located";
  import { menuChoices } from "$lib/mechanics/process-picker";
  import { processPreset, type ProcessPlacement } from "$lib/mechanics/actions";
  import type { ProcessOption } from "$lib/mechanics/processes";
  import HoverIcon from "./HoverIcon.svelte";
  import TemplatePreview from "./TemplatePreview.svelte";
  import FlowRef from "./FlowRef.svelte";

  let { id, scope, expected, kind, option, initial, ambient, source, current, configurable, choose }: {
    id: string;
    scope: ScopeAddress;
    expected: EditGuard;
    kind: MechanicEntry["mechanic"]["type"];
    option: ProcessOption;
    initial?: Location;
    ambient?: Location;
    source?: MechanicEntry;
    current: boolean;
    configurable: boolean;
    choose: (placement: ProcessPlacement) => void;
  } = $props();

  const label = (site: Location) => locationLabel(site, (k,n) => runtime.localizedName(k,n));
  const tiles = $derived.by(() => {
    const entries = runtime.catalogIndex?.entries ?? [];
    return menuChoices(entries.flatMap(({kind, name, tile}) => kind === "tile" && tile?.fluid
      ? [{value: name, text: runtime.localizedName("tile", name) + " → " + runtime.localizedName("fluid", tile.fluid)}] : []), id => id);
  });
  // Keep the edge and preview on the same revision as the eventual edit.
  // A missing saved edge must never silently change to another destination.
  const edges = untrack(() => {
    const relation = option.connection;
    if (!relation) return [];
    return runtime.selectedProject?.settings.connections?.filter(edge =>
      placeKey(edge.relation) === placeKey(relation) &&
      (!option.required_site || locationKey(edge.from) === locationKey(option.required_site))) ?? [];
  });
  const range = $derived.by(() => {
    const flow = option.inlet?.flow;
    return flow && typeof flow === "object" ? flow.Fluid?.temperature : undefined;
  });
  let location = $state.raw(untrack(() => initial));
  let tile = $state(untrack(() => option.needs_tile ? option.tile ?? source?.mechanic.tile : undefined));
  let input = $state<number | undefined>(untrack(() => {
    if (!range) return;
    const saved = source?.mechanic.input;
    if (saved != null && saved >= range[0] && saved <= range[1]) return saved;
    return range[0] === range[1] ? range[0] : undefined;
  }));
  let link = $state(untrack(() => {
    if (current && source?.mechanic.peer) {
      return edges.findIndex(e => locationKey(e.from) === locationKey(initial ?? ambient) &&
        locationKey(e.to) === locationKey(source?.mechanic.peer));
    }
    const local = edges.filter(e => locationKey(e.from) === locationKey(initial ?? ambient));
    return local.length === 1 ? edges.indexOf(local[0]) : edges.length === 1 ? 0 : -1;
  }));
  const edge = $derived(edges[link]);
  const placement = $derived<ProcessPlacement>({
    location: installationSite(edge?.from, location, ambient), peer: edge?.to, tile, input,
  });
  const ready = $derived((!option.needs_tile || !!tile) && (!option.connection || !!edge) &&
    (!option.inlet || (!!range && input != null && Number.isFinite(input) && input >= range[0] && input <= range[1])));
  const unchanged = $derived(current && source?.mechanic.tile === tile &&
    (source?.mechanic.input ?? undefined) === input &&
    locationKey(source?.location) === locationKey(placement.location) && locationKey(source?.mechanic.peer) === locationKey(placement.peer));
</script>

<div {id} class="parameters">
  {#if option.connection}
    <label>有向连接
      <select aria-label="有向连接" bind:value={link} disabled={!edges.length}>
        <option value={-1} disabled>{edges.length ? "选择起点与终点" : "没有可用连接"}</option>
        {#each edges as pair, i}
          <option value={i}>{label(pair.from)} → {label(pair.to)}</option>
        {/each}
      </select>
    </label>
    {#if !edges.length}
      <small role="status">请先在项目或工厂设置中添加
        {runtime.catalogIndex?.relations?.find(r => placeKey(r.id) === placeKey(option.connection!))?.title ?? option.connection.id}。
      </small>
    {/if}
  {:else if !option.required_site}
    <label>安装地点
      <select value={locationKey(location)} onchange={e => {
        const selected = runtime.selectableSites.find(p => locationKey(p) === e.currentTarget.value);
        if (selected || !source?.location) location = selected;
      }}>
        {#if !source?.location}<option value="">跟随默认</option>{/if}
        {#each runtime.selectableSites as p (locationKey(p))}
          <option value={locationKey(p)}>{label(p)}</option>
        {/each}
      </select>
    </label>
  {/if}
  {#if option.needs_tile}
    <label>抽取地格
      {#if tile}<HoverIcon type="tile" name={tile} size={20} />{/if}
      <select aria-label="抽取地格" value={tile ?? ""} onchange={e => tile = e.currentTarget.value || undefined}>
        <option value="" disabled>{tiles.length ? "选择地格与产物" : "没有提供流体的地格"}</option>
        {#each tiles as choice (choice.id)}
          <option value={choice.id}>{choice.text}</option>
        {/each}
      </select>
    </label>
  {/if}
  {#if option.inlet && range}
    <label>入口温度
      <FlowRef flow={option.inlet.flow} dimensions={option.inlet.dimensions} size={18} />
      <input type="number" aria-label="入口温度" min={range[0]} max={range[1]} step="any"
        placeholder={range.join(" – ")} bind:value={input} /> ℃
    </label>
    {#if input != null && (input < range[0] || input > range[1])}
      <small role="status">入口温度须在 {range[0]} 与 {range[1]} ℃ 之间。</small>
    {/if}
  {/if}
  {#if ready}
    {#key JSON.stringify([locationKey(placement.location),locationKey(placement.peer),tile,input])}
      <TemplatePreview {scope} {expected} {option} template={processPreset(kind, option, placement)}
        location={placement.location} apply={configurable || locationKey(location) !== locationKey(initial) ? {
          label: source ? "应用工作点" : "添加工作点",
          chosen: unchanged, run: () => choose(placement),
        } : undefined} />
    {/key}
  {/if}
</div>

<style>
  .parameters { display: grid; min-width: 0; gap: 6px; padding: 6px 2px; }
  label { display: flex; align-items: center; gap: 6px; }
  select, input { flex: 1; min-width: 0; font: inherit; }
  small { color: var(--muted); }
</style>
