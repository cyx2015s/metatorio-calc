<script lang="ts">
  import { dimensionLabel } from "$lib/resource-id";
  import { tick } from "svelte";
  import { runtime } from "$lib/runtime/store.svelte.ts";
  import { presentFlow } from "$lib/dual-var";
  import { normalizeSearch } from "$lib/rich-text";
  import { flowObjectKey } from "$lib/flow-key";
  import { matchesResource } from "$lib/mechanics/flow-selection";
  import type { FlowFilter } from "$lib/mechanic-filter";
  import { locationLabel } from "$lib/mechanics/located";
  import type { DualVar, MechanicEntry } from "$lib/runtime/types";
  import type { MechanicWorkspaceState } from "$lib/mechanics/workspace.svelte";
  import FlowRef from "./FlowRef.svelte";

  let {
    workspace,
    entries,
    expanded,
    focusSearchSeq = 0,
    matchingCount,
    onRequestClose,
  }: {
    workspace: MechanicWorkspaceState;
    entries: MechanicEntry[];
    expanded: boolean;
    focusSearchSeq?: number;
    matchingCount: number;
    onRequestClose?: () => void;
  } = $props();
  type Side = "input" | "output";
  let picker = $state<Side | null>(null);
  let query = $state("");
  let textInput = $state<HTMLInputElement>();
  let lastFocusSeq = 0;

  $effect(() => {
    if (!focusSearchSeq || focusSearchSeq === lastFocusSeq || !expanded) return;
    lastFocusSeq = focusSearchSeq;
    void tick().then(() => {
      textInput?.focus();
      textInput?.select();
    });
  });

  let input = $derived(workspace.input);
  let output = $derived(workspace.output);
  let index = $derived(workspace.index);
  let failures = $derived(workspace.failures);
  let completed = $derived(workspace.completed);
  let active = $derived(workspace.active);
  let pending = $derived(workspace.pending);
  const label = (flow: DualVar) => presentFlow(flow, (kind, name) => runtime.localizedName(kind, name)).description;

  function clearAll() {
    workspace.clearFilters();
    picker = null;
  }

  function handleTextKeydown(event: KeyboardEvent) {
    if (event.key !== "Escape") return;
    event.preventDefault();
    event.stopPropagation();
    if (workspace.textQuery) {
      workspace.textQuery = "";
    } else {
      onRequestClose?.();
    }
  }

  let candidates = $derived.by(() => {
    const objects = new Map<string, DualVar>();
    for (const flows of index.values()) for (const entry of flows) {
      if (picker === "input" ? entry.amount >= 0 : entry.amount <= 0) continue;
      const key = flowObjectKey(entry.flow);
      if (!objects.has(key)) objects.set(key, entry.flow);
    }
    const needle = normalizeSearch(query);
    const literal = query.trim().toLowerCase();
    return [...objects.values()].filter(flow => typeof flow === "object" && flow.Resource
      ? matchesResource(flow.Resource, literal)
      : !needle || normalizeSearch(`${filterLabel({flow})} ${flowObjectKey(flow)}`).includes(needle));
  });

  function setFilter(side: Side, filter: FlowFilter | null) {
    workspace.setFilter(side, filter);
  }
  function temperatures(filter: FlowFilter): [number, number][] {
    const ranges = new Map<string, [number, number]>();
    const key = flowObjectKey(filter.flow);
    for (const flows of index.values()) for (const entry of flows) {
      const range = typeof entry.flow === "string" ? undefined : entry.flow.Fluid?.temperature;
      if (range && flowObjectKey(entry.flow) === key) ranges.set(JSON.stringify(range), range);
    }
    if (filter.temperature) ranges.set(JSON.stringify(filter.temperature), filter.temperature);
    return [...ranges.values()];
  }
  function filterLabel(filter: FlowFilter) {
    const flow = filter.flow;
    if (typeof flow !== "string") {
      if ("Item" in flow || "Entity" in flow) {
        const kind = "Item" in flow ? "item" : "entity";
        const value = Object.values(flow)[0] as {id: string};
        return runtime.localizedName(kind, value.id);
      }
      if ("Fluid" in flow) return runtime.localizedName("fluid", (flow.Fluid as {name: string}).name);
    }
    return label(flow);
  }
</script>

{#if expanded || active}
  <section class="mechanic-filter" aria-label="机制流筛选">
    {#if expanded}
      <div class="text-filter-row">
        <input
          bind:this={textInput}
          type="text"
          class="text-filter-input"
          aria-label="即时搜索机制"
          placeholder="搜索配方、物料、机器、内部 ID 或地点…"
          bind:value={workspace.textQuery}
          onkeydown={handleTextKeydown}
        />
        {#if workspace.textQuery}
          <button
            type="button"
            class="icon-btn"
            aria-label="清除文本搜索"
            title="清除文本搜索"
            onclick={() => { workspace.textQuery = ""; textInput?.focus(); }}
          >×</button>
        {/if}
      </div>
      <div class="filter-fields">
        {#each ["input", "output"] as side}
          {@const direction = side as Side}
          {@const filter = direction === "input" ? input : output}
          <div class="filter-field">
            <span>{direction === "input" ? "消耗" : "产出"}</span>
            <button class="btn choose-flow" aria-label={`选择${direction === "input" ? "消耗" : "产出"}对象`}
              aria-expanded={picker === direction} onclick={() => { picker = picker === direction ? null : direction; query = ""; }}>
              {#if filter}<FlowRef flow={filter.flow} match={filter} nested showQualifiers={false} />{:else}不限 · 选择对象{/if}
            </button>
            {#if filter}
              {#if typeof filter.flow !== "string" && (filter.flow.Item || filter.flow.Entity)}
                <select aria-label={`${direction === "input" ? "消耗" : "产出"}品质`} value={filter.quality ?? "*"}
                  onchange={event => setFilter(direction, {...filter, quality: event.currentTarget.value === "*" ? undefined : event.currentTarget.value})}>
                  <option value="*">任意品质</option>
                  {#each runtime.catalogIndex?.qualities ?? ["normal"] as quality}<option value={quality}>{runtime.localizedName("quality", quality)}</option>{/each}
                </select>
              {:else if typeof filter.flow !== "string" && filter.flow.Fluid}
                <select aria-label={`${direction === "input" ? "消耗" : "产出"}温度`} value={filter.temperature ? JSON.stringify(filter.temperature) : "*"}
                  onchange={event => setFilter(direction, {...filter, temperature: event.currentTarget.value === "*" ? undefined : JSON.parse(event.currentTarget.value)})}>
                  <option value="*">任意温度</option>
                  {#each temperatures(filter) as range}<option value={JSON.stringify(range)}>{range[0] === range[1] ? range[0] : range.join("～")}℃</option>{/each}
                </select>
              {/if}
              <button class="icon-btn" aria-label={`清除${direction === "input" ? "消耗" : "产出"}筛选`} onclick={() => setFilter(direction, null)}>×</button>
            {/if}
          </div>
        {/each}
      </div>
      {#if picker}
        <div class="flow-picker" aria-label="筛选对象候选">
          <input aria-label="搜索筛选对象" placeholder="搜索名称或内部 ID…" bind:value={query} />
          <button class="btn" onclick={() => picker = null}>关闭候选</button>
          <div class="flow-options">
            {#each candidates as flow (flowObjectKey(flow))}
              <button class="flow-option" aria-label={filterLabel({flow})} onclick={() => { setFilter(picker!, {flow}); picker = null; }}><FlowRef {flow} match={{}} nested showQualifiers={false} /></button>
            {:else}<span class="muted">{pending ? "正在读取机制流…" : "没有符合条件的对象"}</span>{/each}
          </div>
        </div>
      {/if}
    {/if}
    <div class="filter-status" role="status">
      {#if active && !(pending && workspace.flowFilterActive)}<strong>显示 {matchingCount} / {entries.length} 个机制</strong>{/if}
      {#each [input, output] as filter, i}
        {#if filter && filter.location !== undefined}
          {@const label = i === 0 ? "消耗地点" : "产出地点"}
          <button class="btn" title={`取消${label}限制`}
            onclick={() => setFilter(i === 0 ? "input" : "output", {...filter, location: undefined})}>
            {label} · {locationLabel(filter.location, (kind, name) => runtime.localizedName(kind, name))} ×
          </button>
        {/if}
        {#if filter?.dimensions?.length}
          <button class="btn" title="取消维度限制"
            onclick={() => setFilter(i === 0 ? "input" : "output", {...filter, dimensions: undefined})}>
            {i === 0 ? "消耗" : "产出"} · {dimensionLabel(filter.dimensions)} ×
          </button>
        {/if}
      {/each}
      {#if pending}<span>正在读取 {completed} / {entries.length}</span>{/if}
      {#if workspace.noColumnCount}<span class="muted">{workspace.noColumnCount} 个机制未展开出生产列</span>{/if}
      {#if failures.length}<span class="warn">{failures.length} 个机制读取失败，尚未判定</span><button class="btn" onclick={() => workspace.retry += 1}>重试</button>{/if}
      {#if expanded && !pending && !failures.length}<span class="muted">消耗与产出取交集 · 先筛选变体，再合并配方</span>{/if}
      {#if active}<button class="btn" onclick={clearAll}>清除筛选</button>{/if}
    </div>
  </section>
{/if}

<style>
  .mechanic-filter { flex: 0 0 auto; padding: 8px; margin-top: 6px; border: 1px solid var(--line); border-radius: var(--radius); background: var(--panel); }
  .text-filter-row { display: flex; align-items: center; gap: 6px; min-width: 0; margin-bottom: 6px; }
  .text-filter-input {
    flex: 1 1 180px;
    min-width: 0;
    max-width: 100%;
    min-height: 28px;
    padding: 0 8px;
    color: var(--text);
    background: var(--input-bg);
    border: 1px solid var(--line-strong);
    border-radius: var(--radius-sm);
    font-size: 11.5px;
    transition: border-color var(--transition-fast, 120ms cubic-bezier(0.22, 1, 0.36, 1)),
      box-shadow var(--transition-fast, 120ms cubic-bezier(0.22, 1, 0.36, 1));
  }
  .text-filter-input::placeholder { color: var(--faint); }
  .text-filter-input:focus {
    border-color: var(--accent);
    outline: none;
    box-shadow: 0 0 0 1px var(--accent);
  }
  .filter-fields, .filter-field, .filter-status { display: flex; align-items: center; flex-wrap: wrap; gap: 6px; }
  .filter-fields { gap: 8px 16px; }
  .filter-field > span { font-size: 12px; color: var(--muted); }
  .choose-flow { max-width: 240px; white-space: nowrap; }
  select { max-width: 150px; }
  .filter-status { font-size: 12px; color: var(--muted); margin-top: 4px; }
  .filter-status strong { color: var(--text); }
  .flow-picker { margin-top: 8px; padding-top: 8px; border-top: 1px solid var(--line); }
  .flow-picker input { width: min(260px, 70%); margin-right: 6px; }
  .flow-options { display: flex; flex-wrap: wrap; align-content: flex-start; gap: 4px; max-height: 180px; overflow: auto; margin-top: 6px; }
  .flow-option { padding: 5px 8px; border: 1px solid var(--line); border-radius: 4px; color: var(--text); background: var(--bg); cursor: pointer; }
  .flow-option:hover { border-color: var(--accent); }
</style>
