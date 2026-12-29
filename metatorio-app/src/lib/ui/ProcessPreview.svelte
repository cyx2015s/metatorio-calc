<script lang="ts">
  import { untrack } from "svelte";
  import { diagnosticFrom } from "$lib/diagnostic";
  import { isEnergyFlow } from "$lib/dual-var";
  import { matchesProcess, type ProcessOption } from "$lib/mechanics/processes";
  import { processPreview } from "$lib/runtime/client";
  import FlowRef from "./FlowRef.svelte";

  let { id, request, option, location }: {
    id: string;
    request: Parameters<typeof processPreview>[0];
    option: ProcessOption;
    location: Parameters<typeof processPreview>[2];
  } = $props();

  // Mounted for one explicit choice within a keyed menu. Closing or switching
  // it disposes the await block, including any response still in flight.
  const read = untrack(() => processPreview(request, option.process, location));
</script>

<section {id} aria-label="单台额定工作点" aria-live="polite">
  <strong>单台额定工作点</strong>
  {#await read}
    <p>正在读取工作点…</p>
  {:then mode}
    {#if !matchesProcess(option, mode.machine)}
      <p role="alert">设备或品质与目录不符，请刷新后重新选择。</p>
    {:else}
      <p>地点 · {mode.site.surface ?? mode.site.planet ?? "未指定"}</p>
      {#if mode.site.missing_tile || !mode.site.machine_allowed}
        <p role="status">
          {#if mode.site.missing_tile}此地点缺少地格 {mode.site.missing_tile}。{/if}
          {#if !mode.site.machine_allowed}此地点不满足设备的建造条件。{/if}
          {mode.site.ignore_surface_conditions ? "自动规划已放宽地表条件。" : "手工可试算，自动规划不会在此新增这个工作点。"}
        </p>
      {/if}
      {#if mode.site.heating_watts === null || mode.site.heating_watts < 0}
        <p role="alert">无效的环境供暖负荷</p>
      {:else if mode.site.heating_watts > 0}
        <p>每台还需供暖 <span class="mono">{mode.site.heating_watts} W</span></p>
      {/if}
      <strong>额定净流量</strong>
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
