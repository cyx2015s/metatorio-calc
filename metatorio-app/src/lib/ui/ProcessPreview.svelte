<script lang="ts">
  import { untrack } from "svelte";
  import { diagnosticFrom } from "$lib/diagnostic";
  import { isEnergyFlow } from "$lib/dual-var";
  import { matchesProcess, type ProcessOption } from "$lib/mechanics/processes";
  import { processPreview } from "$lib/runtime/client";
  import FlowRef from "./FlowRef.svelte";

  let { id, request, option }: {
    id: string;
    request: Parameters<typeof processPreview>[0];
    option: ProcessOption;
  } = $props();

  // Mounted for one explicit choice within a keyed menu. Closing or switching
  // it disposes the await block, including any response still in flight.
  const read = untrack(() => processPreview(request, option.process));
</script>

<section {id} aria-label="单台额定工作点" aria-live="polite">
  <strong>单台额定工作点</strong>
  <p>不含地点供暖等环境负载。实际地点能否使用，以工厂校验为准。</p>
  {#await read}
    <p>正在读取工作点…</p>
  {:then mode}
    {#if !matchesProcess(option, mode.machine)}
      <p role="alert">设备或品质与目录不符，请刷新后重新选择。</p>
    {:else}
      <strong>净流量</strong>
      {#each mode.net as [flow, amount]}
        <div>
          <FlowRef {flow} size={18} />
          {#if amount === null}
            <span role="alert">无效净流量</span>
          {:else}
            <span class="mono">{amount > 0 ? "+" : ""}{amount}{isEnergyFlow(flow) ? " W" : "/s"}</span>
          {/if}
        </div>
      {/each}
      {#if mode.returns.length}
        <strong>同时输入和返还的物料</strong>
        {#each mode.returns as [flow, input, output]}
          <div>
            <FlowRef {flow} size={18} />
            {#if input !== null && input < 0 && output !== null && output > 0}
              <span class="mono">输入 {-input}/s · 返还 {output}/s</span>
            {:else}
              <span role="alert">无效返还流量</span>
            {/if}
          </div>
        {/each}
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
  div { display: flex; flex-wrap: wrap; justify-content: space-between; align-items: center; gap: 4px; }
  .mono { font-variant-numeric: tabular-nums; }
</style>
