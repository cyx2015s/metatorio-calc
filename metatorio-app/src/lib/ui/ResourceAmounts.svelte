<script lang="ts">
  import { balanceKey } from "$lib/flow-key";
  import { locationLabel } from "$lib/mechanics/located";
  import { rateMagnitude } from "$lib/flow-rate";
  import { richTextPlain } from "$lib/rich-text";
  import type { BoundaryFlow_Serialize as BoundaryFlow, SupplyUsage_Serialize as SupplyUsage } from "$lib/runtime/bindings";
  import { runtime } from "$lib/runtime/store.svelte";
  import type { DualVar, TimeScale } from "$lib/runtime/types";
  import { fmt } from "./analysis/analysis";
  import FlowRef from "./FlowRef.svelte";
  import LocationIcon from "./LocationIcon.svelte";

  let { label, entries = [], timeScale }: {
    label: string;
    entries?: SupplyUsage[] | BoundaryFlow[];
    timeScale: TimeScale;
  } = $props();

  const pageSize = 40;
  let open = $state(true);
  let page = $state(0);
  const last = $derived(Math.ceil(entries.length / pageSize) - 1);
  const current = $derived(Math.min(page, last));
  const name = (kind: string, id: string) => richTextPlain(runtime.localizedName(kind, id));

  function rate(flow: DualVar, amount: number | null) {
    if (amount == null) return "—";
    return (amount < 0 ? "−" : "") + rateMagnitude(flow, amount, timeScale);
  }
</script>

{#if entries.length}
  <details class:transactions={"cost" in entries[0]} bind:open>
    <summary>{label} · {entries.length} 项</summary>
    {#if open}
      {#if last > 0}
        <div class="pages">
          <button class="btn" disabled={!current} onclick={() => (page = current - 1)}>上一页</button>
          <span>{current + 1} / {last + 1}</span>
          <button class="btn" disabled={current === last} onclick={() => (page = current + 1)}>下一页</button>
        </div>
      {/if}
      {#key current}
        <div class="entries">
          {#each entries.slice(current * pageSize, (current + 1) * pageSize) as entry (balanceKey(entry.resource))}
            {@const { flow, location } = entry.resource}
            {@const order = "role" in entry && entry.role === "order"}
            <div class="entry" class:transaction={"cost" in entry} class:target-result={order}>
              <div>
                <FlowRef {flow} dimensions={entry.resource.dimensions} size={18} grow flowRate={entry.amount ?? undefined} rateBasis="solution" />
                <strong>{order ? "实交 " : ""}{rate(flow, entry.amount)}</strong>
              </div>
              <div>
                {#if location}
                  <LocationIcon {location} size={16} caption={false} />
                  <span>{locationLabel(location, name)}</span>
                {/if}
                {#if "cost" in entry}
                  <span class="detail" title="该项总费用，负值表示收益">费用 {fmt(entry.cost)}</span>
                {:else if order}
                  <span class="detail" title="同一资源的直接目标已合并。实交为计入外供、处置后的总量，负数表示流入。">
                    {entry.direct_target == null ? "表达式目标" : "直接目标 " + rate(flow, entry.direct_target)}
                  </span>
                {/if}
              </div>
            </div>
          {/each}
        </div>
      {/key}
    {/if}
  </details>
{/if}

<style>
  details { font-size: 12px; color: var(--muted); margin-top: 8px; min-width: 0; }
  summary { cursor: pointer; }
  .pages, .entry > div { display: flex; align-items: center; flex-wrap: wrap; gap: 2px 5px; }
  .pages { justify-content: space-between; margin: 4px 0; }
  .pages button { font-size: 11px; padding: 2px 5px; }
  .entries { max-height: min(30vh, 240px); overflow-y: auto; }
  .entry { padding-block: 4px; overflow-wrap: anywhere; }
  .entry + .entry { border-top: 1px solid var(--line); }
  strong, .detail { margin-inline-start: auto; font: 500 12px var(--mono); }
  strong { color: var(--text); }
</style>
