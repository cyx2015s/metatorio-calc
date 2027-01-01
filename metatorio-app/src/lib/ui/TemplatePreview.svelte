<script lang="ts">
  import { untrack } from "svelte";
  import { diagnosticFrom } from "$lib/diagnostic";
  import { previewTemplate } from "$lib/runtime/client";
  import type { ScopeAddress } from "$lib/runtime/scope";
  import { runtime, type EditGuard } from "$lib/runtime/store.svelte";
  import type { Location } from "$lib/runtime/types";
  import UnitRates from "./UnitRates.svelte";
  import { matchesProcess, type ProcessOption } from "$lib/mechanics/processes";

  let { expected, scope, template, location, option, id, apply }: {
    expected: EditGuard;
    scope: ScopeAddress;
    template: Parameters<typeof previewTemplate>[1];
    location?: Location;
    option?: ProcessOption;
    id?: string;
    apply?: {label: string; chosen: boolean; run: () => void};
  } = $props();
  const label = $derived(option ? (option.machine ? "单台工作点" : "单位负荷工作点") : "试配结果");

  // Keep the opening guard. Remount when the user selects a different
  // template, so a late answer cannot describe the next submission.
  const read = untrack(() => previewTemplate({...expected, scope:scope.target}, template, location ?? null));
</script>

<section {id} aria-label={label} aria-live="polite">
  {#if option}<strong>{label}</strong>{/if}
  {#await read}
    <span>{option ? "正在读取工作点…" : "正在试配…"}</span>
  {:then result}
    {@const machine = result.configuration.machine}
    {#if !option && machine?.id}
      <strong>设备 · {runtime.localizedName("entity", machine.id)} · {runtime.localizedName("quality", machine.quality)}</strong>
    {/if}
    {#if option && !matchesProcess(option, machine)}
      <span role="alert">设备或品质与目录不符，请刷新后重新选择。</span>
    {:else if result.expansion.error}
      <span role="status">尚需调整 · {result.expansion.error}</span>
    {:else if result.expansion.flows}
      <UnitRates site={result.site} flows={result.expansion.flows} returns={result.expansion.returns} />
      {#if apply}
        <button class="btn" type="button" disabled={apply.chosen} onclick={apply.run}>
          {apply.chosen ? "已应用" : apply.label}
        </button>
      {/if}
    {:else}
      <span>配置尚未产生生产列，可继续补充字段。</span>
    {/if}
  {:catch error}
    <span role="alert">试配失败 · {diagnosticFrom(error).message}</span>
  {/await}
</section>

<style>
  section { display: grid; gap: 4px; padding: 6px 10px; border-left: 2px solid var(--line-strong);
    color: var(--text); min-width: 0; overflow-wrap: anywhere; max-height: min(34vh, 340px); overflow-y: auto;
    font-size: 12px; line-height: 1.5; }
  [role="alert"] { color: var(--danger); }
</style>
