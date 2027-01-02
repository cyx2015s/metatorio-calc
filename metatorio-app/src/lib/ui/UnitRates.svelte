<script lang="ts">
  import { isEnergyFlow } from "$lib/dual-var";
  import { runtime } from "$lib/runtime/store.svelte";
  import { locationLabel } from "$lib/mechanics/located";
  import type { ProductionPreview_Serialize as Preview } from "$lib/runtime/bindings";
  import FlowRef from "./FlowRef.svelte";

  let { site, flows, returns = [] }: {
    site: Preview["site"];
    flows: NonNullable<Preview["expansion"]["flows"]>;
    returns?: Preview["expansion"]["returns"];
  } = $props();
</script>

{#if site}
  <p>地点 · {locationLabel(site.environment.location,(k,n)=>runtime.localizedName(k,n))}
    {#if site.environment.surface} / {runtime.localizedName("surface",site.environment.surface)}{/if}
  </p>
  {#if site.missing_tile || !site.machine_allowed}
    <p role="status">
      {#if site.missing_tile}此地点缺少地格 {site.missing_tile}。{/if}
      {#if !site.machine_allowed}此地点不满足设备的建造条件。{/if}
      {site.ignore_surface_conditions ? "自动规划已放宽地表条件。" : "手工可试算，自动规划不会在此新增这个工作点。"}
    </p>
  {/if}
  {#if site.heating_watts === null || site.heating_watts < 0}
    <p role="alert">无效的环境供暖负荷</p>
  {:else if site.heating_watts > 0}
    <p>每台供暖 <span class="mono">{site.heating_watts} W</span>，已计入净流量</p>
  {/if}
{/if}
<strong>单位负荷净流量</strong>
{#if !flows.length}
  <p>所有流均已抵消</p>
{:else}
  {#each flows as [{location, flow, dimensions}, amount]}
    <div>
      {#if location}<span class="place">{locationLabel(location, (k,n) => runtime.localizedName(k,n))}</span>{/if}
      <FlowRef {flow} {dimensions} size={18} />
      {#if amount === null}
        <span role="alert">无效净流量</span>
      {:else}
        <span class="mono">{amount > 0 ? "+" : ""}{amount}{isEnergyFlow(flow) ? " W" : "/s"}</span>
      {/if}
    </div>
  {/each}
{/if}
{#if returns.length}
  <strong>同时输入和返还的流</strong>
  {#each returns as [{location, flow, dimensions}, input, output]}
    <div>
      {#if location}<span class="place">{locationLabel(location, (k,n) => runtime.localizedName(k,n))}</span>{/if}
      <FlowRef {flow} {dimensions} size={18} />
      {#if input !== null && input < 0 && output !== null && output > 0}
        {@const unit = isEnergyFlow(flow) ? " W" : "/s"}
        <span class="mono">输入 {-input}{unit} · 返还 {output}{unit}</span>
      {:else}
        <span role="alert">无效返还流量</span>
      {/if}
    </div>
  {/each}
{/if}

<style>
  p, .place { margin: 0; color: var(--muted); line-height: 1.5; }
  [role="alert"] { color: var(--danger); }
  div { display: flex; flex-wrap: wrap; justify-content: space-between; align-items: center; gap: 4px; }
  .mono { margin-left: auto; font-variant-numeric: tabular-nums; }
</style>
