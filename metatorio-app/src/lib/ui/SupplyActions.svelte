<script lang="ts">
  import type { PlanningInputs } from "$lib/planning-inputs.svelte";
  import { runtime } from "$lib/runtime/store.svelte";
  import LocationPicker from "./LocationPicker.svelte";

  let { inputs, compact = false }: { inputs: PlanningInputs; compact?: boolean } = $props();
</script>

<div class="supply-actions" class:compact>
  <div class="energy">
    <button
      class="btn"
      class:ready={inputs.hasFreeEnergy}
      data-guide={compact ? undefined : "energy"}
      disabled={inputs.addingEnergy || inputs.hasFreeEnergy || !runtime.activeContext}
      title={inputs.hasFreeEnergy ? "电力和热量已配置为零成本外部输入" : "跳过发电与供热，将这两项外部输入设为无限、零成本"}
      onclick={inputs.addFreeEnergy}
    >
      {#if inputs.hasFreeEnergy}
        <span aria-hidden="true">✓</span>{compact ? "已接入免费能源" : "已接入免费电力与热量"}
      {:else}
        {compact ? "接入免费电力与热量" : "+ 免费电力与热量"}
      {/if}
    </button>
    {#if runtime.selectedUniverse && !compact}
      <LocationPicker value={runtime.universeAddLocation} label="外部输入默认地点" onChange={location => runtime.universeAddLocation = location} />
    {/if}
  </div>
  <button
    class="btn"
    data-guide={compact ? undefined : "custom"}
    disabled={!runtime.activeContext}
    onclick={inputs.addInput}
  >{compact ? "自定义外部输入" : "+ 添加外部输入"}</button>
</div>

<style>
  .supply-actions {
    display: grid;
    gap: 7px;
    margin-bottom: 10px;
  }
  .energy, .compact {
    display: flex;
    align-items: center;
    gap: 6px;
  }
  .btn { scroll-margin-block: 8px; }
  .energy .btn { flex: 1; }
  .compact { flex-wrap: wrap; margin: 0; }
  .compact .btn { font-size: 12px; }
  .btn.ready:disabled {
    color: var(--ok);
    border-color: var(--ok-line);
    background: var(--ok-dim);
    opacity: 1;
    cursor: default;
  }
</style>
