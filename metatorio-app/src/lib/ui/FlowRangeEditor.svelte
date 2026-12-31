<script lang="ts">
  import type { DispatchResult, DualVar } from '$lib/runtime/types';
  import type { EditGuard } from '$lib/runtime/store.svelte';
  import type { PlanningInputs } from '$lib/planning-inputs.svelte';
  import { underflowed } from './input';
  let {flow, inputs, onChange}: {
    flow: DualVar;
    inputs: PlanningInputs;
    onChange: (flow: DualVar, expected: EditGuard) => Promise<DispatchResult | boolean | undefined> | undefined;
  } = $props();
  const fluid = $derived(typeof flow === 'string' ? undefined : flow.Fluid);
  function change(input: HTMLInputElement, expected: EditGuard, side: number) {
    if (!fluid) return false;
    const token = input.value.trim(), value = Number(token);
    if (!/^[0-9.eE+-]+$/.test(token) || !Number.isFinite(value) || underflowed(input, value)) {
      input.setCustomValidity('请输入可表示的有限温度。');
      input.reportValidity();
      input.setCustomValidity('');
      return false;
    }
    const range: [number, number] = [...fluid.temperature];
    range[side] = value;
    range.sort((a,b) => a-b);
    return onChange({Fluid: {name: fluid.name, temperature: range}}, expected);
  }
</script>
{#if fluid}<span class="temp-range">
  {#each ['期望温度下限（℃）', '期望温度上限（℃）'] as label, side}
    {#if side}<span>~</span>{/if}
    <input aria-label={label} title="{label} {fluid.temperature[side]}" inputmode="decimal"
      use:inputs.numeric={{ value: fluid.temperature[side], write: (input, expected) => change(input, expected, side) }} />
  {/each}
  <span>℃</span>
</span>{/if}
<style>
  .temp-range {display:inline-flex;align-items:center;gap:2px;font-size:10px;color:var(--muted)}
  input {width:40px;min-width:0;padding:3px;border:1px solid var(--line);background:var(--panel);color:var(--text);border-radius:var(--radius-sm);font:inherit}
</style>
