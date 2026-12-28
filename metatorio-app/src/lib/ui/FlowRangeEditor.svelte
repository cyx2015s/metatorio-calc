<script lang="ts">
  import type { DualVar } from '$lib/runtime/types';
  import type { EditGuard } from '$lib/runtime/store.svelte';
  import { beginEdit, editGuard, sameEdit } from './edit-guard';
  import { publishedValue, underflowed } from './input';
  let {flow, project, onChange}: {
    flow: DualVar; project?: number; onChange: (flow: DualVar, expected?: EditGuard) => void | Promise<unknown>
  } = $props();
  const fluid = $derived(typeof flow === 'string' ? undefined : flow.Fluid);
  async function change(input: HTMLInputElement, side: number) {
    if (!fluid) return;
    const raw = input.value, token = raw.trim(), value = Number(token);
    if (!/^[0-9.eE+-]+$/.test(token) || !Number.isFinite(value) || underflowed(input, value)) {
      input.value = String(fluid.temperature[side]);
      input.setCustomValidity('请输入可表示的有限温度。');
      input.reportValidity();
      input.setCustomValidity('');
      return;
    }
    const expected = project == null ? undefined : editGuard(input, project);
    const range: [number, number] = [...fluid.temperature];
    range[side] = value;
    range.sort((a,b) => a-b);
    try {
      await onChange({Fluid: {name: fluid.name, temperature: range}}, expected);
    } catch {
      // Runtime displays the conflict. Never leave a rejected range in the form.
    }
    if (fluid && expected && sameEdit(input, expected, raw)) input.value = String(fluid.temperature[side]);
  }
</script>
{#if fluid}<span class="temp-range">
  {#each ['期望温度下限（℃）', '期望温度上限（℃）'] as label, side}
    {#if side}<span>~</span>{/if}
    <input aria-label={label} title="{label} {fluid.temperature[side]}" use:publishedValue={fluid.temperature[side]}
      inputmode="decimal"
      onfocus={e => { if (project != null) beginEdit(e.currentTarget, project); }}
      onchange={e => void change(e.currentTarget, side)} />
  {/each}
  <span>℃</span>
</span>{/if}
<style>
  .temp-range {display:inline-flex;align-items:center;gap:2px;font-size:10px;color:var(--muted)}
  input {width:40px;min-width:0;padding:3px;border:1px solid var(--line);background:var(--panel);color:var(--text);border-radius:var(--radius-sm);font:inherit}
</style>
