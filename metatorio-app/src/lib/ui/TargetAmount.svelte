<script lang="ts">
  import { isEnergyFlow } from "$lib/dual-var";
  import { networkRate } from "$lib/mechanics/network";
  import { runtime } from "$lib/runtime/store.svelte";
  import type { FlowTarget } from "$lib/runtime/types";
  import type { PlanningInputs } from "$lib/planning-inputs.svelte";
  import { parseTargetRate, rateFactor, rateUnit } from "$lib/target-rate";
  import { beginEdit, continueEdit, editGuard, sameEdit } from "./edit-guard";
  import { publishedValue } from "./input";

  let { target, inputs, large = false }: {
    target: FlowTarget;
    inputs: PlanningInputs;
    large?: boolean;
  } = $props();

  const scale = $derived(runtime.projectFor(inputs.scope)?.settings.time_scale ?? "seconds");
  const energy = $derived(isEnergyFlow(target.flow));
  const hint = $derived(energy ? "可输入 5 MW 或 2*500 kW" : "支持算式与速率，例如 45*4、60/min 或 2/s");
  let invalid = $state(false);
  let cancelled = false;
  $effect(() => {
    void target.amount;
    void target.flow;
    invalid = false;
  });

  function format(amount: number | null) {
    if (amount == null || !Number.isFinite(amount)) return "";
    if (energy) return (amount < 0 ? "-" : "") + networkRate(target.flow, amount, "seconds");
    return String(Number((amount * rateFactor(scale)).toPrecision(12)));
  }

  async function commit(input: HTMLInputElement) {
    if (!input.isConnected || cancelled) return;
    const amount = parseTargetRate(input.value, scale, energy);
    invalid = amount === null;
    input.value = format(amount ?? target.amount);
    if (amount === null || amount === target.amount) return;
    const expected = editGuard(input, inputs.scope.project);
    const formatted = input.value;
    const receipt = await inputs.setAmount(target, amount, expected);
    if (!sameEdit(input, expected, formatted)) return;
    if (receipt) continueEdit(input, expected, formatted, receipt);
    input.value = format(target.amount);
  }
</script>

<span class="quantity" class:large data-target-id={target.id}>
  <input
    class="num"
    type="text"
    aria-label="目标数量"
    aria-invalid={invalid || undefined}
    title={hint}
    spellcheck="false"
    use:publishedValue={format(target.amount)}
    onfocus={e => { cancelled = false; beginEdit(e.currentTarget, inputs.scope.project); }}
    oninput={() => invalid = false}
    onkeydown={(event) => {
      if (event.isComposing) return;
      if (event.key === "Escape") {
        cancelled = true;
        event.currentTarget.value = format(target.amount);
        invalid = false;
      } else if (event.key !== "Enter") return;
      event.preventDefault();
      event.stopPropagation();
      event.currentTarget.blur();
    }}
    onchange={(event) => commit(event.currentTarget)}
  />
  {#if !energy}<span class="unit">{rateUnit(scale)}</span>{/if}
  {#if invalid}
    <span class="invalid" role="status">算式无效，已恢复原值</span>
  {/if}
</span>

<style>
  .quantity {
    display: grid;
    grid-template-columns: auto auto;
    align-items: center;
    gap: 4px;
    font: 12px var(--mono);
  }
  .num {
    min-width: 0;
    width: 76px;
    height: 32px;
    padding-inline: 6px;
    text-align: right;
    background: var(--input-bg);
    border: 1px solid var(--line-strong);
    border-radius: var(--radius-sm);
  }
  .large .num {
    width: clamp(92px, 23cqw, 148px);
    height: 38px;
    font-size: 15px;
  }
  .num:focus {
    outline: 2px solid var(--accent);
    outline-offset: 1px;
    border-color: var(--accent);
  }
  .unit { color: var(--muted); }
  .num[aria-invalid] { border-color: var(--danger); }
  .invalid {
    grid-column: 1 / -1;
    color: var(--danger);
    font: 12px/1.45 var(--sans);
    max-width: 10em;
  }
</style>
