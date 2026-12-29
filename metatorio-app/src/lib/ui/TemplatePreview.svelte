<script lang="ts">
  import { untrack } from "svelte";
  import { diagnosticFrom } from "$lib/diagnostic";
  import { previewTemplate } from "$lib/runtime/client";
  import { scopeTarget, type MechanicScope } from "$lib/runtime/mechanic-commands";
  import { runtime, type EditGuard } from "$lib/runtime/store.svelte";
  import type { Location } from "$lib/runtime/types";
  import UnitRates from "./UnitRates.svelte";

  let { expected, scope, template, location }: {
    expected: EditGuard;
    scope: MechanicScope;
    template: Parameters<typeof previewTemplate>[1];
    location?: Location;
  } = $props();

  // Keep the opening guard. Remount when the user selects a different
  // template, so a late answer cannot describe the next submission.
  const read = untrack(() => previewTemplate({...expected, scope:scopeTarget(scope)}, template, location ?? null));
</script>

<section aria-label="试配结果" aria-live="polite">
  {#await read}
    <span>正在试配…</span>
  {:then result}
    {@const machine = result.configuration.machine}
    {#if machine?.id}
      <strong>设备 · {runtime.localizedName("entity", machine.id)} · {runtime.localizedName("quality", machine.quality)}</strong>
    {/if}
    {#if result.expansion.error}
      <span role="status">尚需调整 · {result.expansion.error}</span>
    {:else if result.expansion.flows}
      <UnitRates site={result.site} flows={result.expansion.flows} returns={result.returns} />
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
