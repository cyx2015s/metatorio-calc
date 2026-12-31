<script lang="ts">
  import { channelLabel } from "$lib/dual-var";
  import { rateMagnitude } from "$lib/flow-rate";
  import type { SolveDiagnostics, TimeScale, Resource } from "$lib/runtime/types";
  import FlowRef from "./FlowRef.svelte";
  import LocationIcon from "./LocationIcon.svelte";

  let { transfers, timeScale }: {
    transfers: SolveDiagnostics["transfers"] | null;
    timeScale: TimeScale;
  } = $props();
  let open = $state(false);
</script>

{#snippet endpoint(resource: Resource)}
  {#if resource.location}<LocationIcon location={resource.location} size={18} />{/if}
  <FlowRef flow={resource.flow} dimensions={resource.dimensions} size={18} />
{/snippet}

{#if transfers?.length}
  <details class="transfers" bind:open={open}>
    <summary>资源转换 · {transfers.length} 项</summary>
    {#if open}
      {#each transfers as transfer}
        <div class="transfer-row">
          {@render endpoint(transfer.from)}
          {channelLabel(transfer.from.flow, transfer.from_channel)}
          <span>→</span>
          {@render endpoint(transfer.to)}
          {channelLabel(transfer.to.flow, transfer.to_channel)}
          <strong>{rateMagnitude(transfer.from.flow, transfer.amount ?? NaN, timeScale)}</strong>
          {#if transfer.heat}
            {@const [port, watts] = transfer.heat}
            <span>释放热量 {rateMagnitude(port.flow, watts ?? NaN, timeScale)}</span>
            {@render endpoint(port)}
          {/if}
        </div>
      {/each}
    {/if}
  </details>
{/if}

<style>
  .transfers { font-size: 12px; color: var(--muted); margin-top: 8px; }
  .transfers summary { cursor: pointer; }
  .transfers[open] { max-height: min(35vh, 320px); overflow-y: auto; }
  .transfer-row { display: flex; flex-wrap: wrap; align-items: center; gap: 3px 5px; padding-block: 5px; }
  .transfer-row strong { margin-inline-start: auto; color: var(--text); font: 500 12px var(--mono); }
</style>
