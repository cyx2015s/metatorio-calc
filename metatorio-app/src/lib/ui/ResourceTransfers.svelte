<script lang="ts">
  import { channelLabel } from "$lib/dual-var";
  import { networkRate } from "$lib/mechanics/network";
  import type { SolveDiagnostics, TimeScale } from "$lib/runtime/types";
  import FlowRef from "./FlowRef.svelte";
  import LocationIcon from "./LocationIcon.svelte";

  let { transfers, timeScale }: {
    transfers: SolveDiagnostics["transfers"] | null;
    timeScale: TimeScale;
  } = $props();
  let open = $state(false);
</script>

{#if transfers?.length}
  <details class="transfers" bind:open={open}>
    <summary>资源转换 · {transfers.length} 项</summary>
    {#if open}
      {#each transfers as transfer}
        <div class="transfer-row">
          {#if transfer.location}<LocationIcon location={transfer.location} size={18} />{/if}
          <FlowRef flow={transfer.from} size={18} />
          {channelLabel(transfer.from, transfer.from_channel)}
          <span>→</span>
          <FlowRef flow={transfer.to} size={18} />
          {channelLabel(transfer.to, transfer.to_channel)}
          <strong>{networkRate(transfer.from, transfer.amount ?? NaN, timeScale)}</strong>
          {#if transfer.heat}
            {@const [port, watts] = transfer.heat}
            <span>释放热量 {networkRate(port, watts ?? NaN, timeScale)}</span>
            <FlowRef flow={port} size={18} />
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
