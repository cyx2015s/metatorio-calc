<script lang="ts">
  import { displayedCost, internalCost } from "$lib/external-input-shortcuts";
  import { runtime, type EditGuard } from "$lib/runtime/store.svelte";
  import type { DispatchResult, DualVar } from "$lib/runtime/types";
  import { beginEdit, continueEdit, editGuard, sameEdit } from "./edit-guard";
  import { publishedValue, underflowed } from "./input";

  let { project, flow, label, penalty, disabled = false, compact = false, onPrice }: {
    project: number;
    flow: DualVar;
    label: string;
    penalty?: number | null;
    disabled?: boolean;
    compact?: boolean;
    onPrice: (value: number, expected: EditGuard) => Promise<DispatchResult | void>;
  } = $props();

  const implicit = $derived(penalty === undefined);
  const scale = $derived(runtime.selectedProject?.settings.time_scale ?? "seconds");
  const price = $derived(displayedCost(flow, penalty === null ? NaN : penalty ?? 0, scale));
  const title = $derived(implicit ? "编辑成本后保存为手动外部输入" : "外部输入成本");

  async function change(input: HTMLInputElement) {
    const raw = input.value, expected = editGuard(input, project);
    const value = input.valueAsNumber;
    const cost = price.internal ? value : internalCost(flow, value, scale);
    if (underflowed(input) || cost == null || !Number.isFinite(cost) || cost < 0) {
      input.value = String(price.value);
      input.setCustomValidity("成本必须是可表示的非负数，免费请填 0");
      input.reportValidity();
      input.setCustomValidity("");
      return;
    }
    const receipt = await onPrice(cost, expected).catch(() => undefined);
    if (!sameEdit(input, expected, raw)) return;
    if (receipt) continueEdit(input, expected, raw, receipt);
    input.value = String(price.value);
  }
</script>

<input class="num" class:compact type="number" min="0" step={compact ? "any" : "0.1"}
  aria-label={`${implicit ? "外部成本" : "外部输入成本"}：${label}`}
  title={`${title}（${price.unit}）：${label}`} use:publishedValue={price.value} {disabled}
  onfocus={event => beginEdit(event.currentTarget, project)}
  onchange={event => void change(event.currentTarget)} />
{#if price.internal}<span>{price.unit}</span>{/if}

<style>
  .num {
    width: 62px;
    min-height: 26px;
    padding: 0 6px;
    color: var(--text);
    background: var(--input-bg);
    border: 1px solid var(--line-strong);
    border-radius: var(--radius-sm);
    font-family: var(--mono);
    font-size: 12px;
    text-align: right;
    transition: border-color var(--transition-fast), box-shadow var(--transition-fast);
  }
  .num.compact { width: 52px; flex: 0 0 auto; padding: 0 5px; }
  .num:focus {
    border-color: var(--accent);
    outline: none;
    box-shadow: 0 0 0 1px var(--accent);
  }
  @media (max-width: 1360px) {
    .num { width: 56px; }
    .num.compact { width: 46px; }
  }
  @media (max-width: 1120px) {
    .num { width: 54px; }
  }
</style>
