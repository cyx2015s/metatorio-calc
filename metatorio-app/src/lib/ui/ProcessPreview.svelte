<script lang="ts">
  import { untrack } from "svelte";
  import { diagnosticFrom } from "$lib/diagnostic";
  import { matchesProcess, type ProcessOption } from "$lib/mechanics/processes";
  import { processPreview } from "$lib/runtime/client";
  import UnitRates from "./UnitRates.svelte";

  let { id, request, option, location, tile, apply }: {
    id: string;
    request: Parameters<typeof processPreview>[0];
    option: ProcessOption;
    tile?: string;
    apply?: {label: string; chosen: boolean; run: () => void};
    location: Parameters<typeof processPreview>[2];
  } = $props();

  // Mounted for one explicit choice within a keyed menu. Closing or switching
  // it disposes the await block, including any response still in flight.
  const label = $derived(option.machine ? "单台额定工作点" : "单位负荷工作点");
  const read = untrack(() => processPreview(request, tile ? {...option.process, tile} : option.process, location));
</script>

<section {id} aria-label={label} aria-live="polite">
  <strong>{label}</strong>
  {#await read}
    <p>正在读取工作点…</p>
  {:then mode}
    {#if !matchesProcess(option, mode.machine)}
      <p role="alert">设备或品质与目录不符，请刷新后重新选择。</p>
    {:else}
      <UnitRates site={mode.site} flows={mode.net} returns={mode.returns} nominal={!!option.machine} />
      {#if apply}
        <button class="btn" type="button" disabled={apply.chosen} onclick={apply.run}>{apply.chosen ? "已应用" : apply.label}</button>
      {/if}
    {/if}
  {:catch error}
    <p role="alert">{diagnosticFrom(error).message}</p>
  {/await}
</section>

<style>
  section { display: grid; min-width: 0; gap: 4px; padding: 4px 8px; border-left: 2px solid var(--line-strong); }
  p { margin: 0; color: var(--muted); line-height: 1.5; }
  [role="alert"] { color: var(--danger); }
</style>
