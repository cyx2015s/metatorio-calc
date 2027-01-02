<script lang="ts">
  import type {
    ProcessAxis_Serialize as Axis, ProcessValue_Serialize as Choice, ProcessValues_Serialize as Page,
  } from "$lib/runtime/bindings";
  import { processValues } from "$lib/runtime/client";
  import { runtime } from "$lib/runtime/store.svelte";
  import { menuChoices } from "$lib/mechanics/process-picker";
  import CatalogPages, { type Position } from "./CatalogPages.svelte";

  let { axis, index, label, selected, choose, source = null, all = "全部" }: {
    axis: Axis;
    index: number;
    source?: number | null;
    label: string;
    selected?: Choice;
    choose: (choice?: Choice) => void;
    all?: string;
  } = $props();

  const large = $derived(axis.values.matched > axis.values.entries.length);
  let search = $state("");
  let position = $state.raw<Position>({ offset: 0 });
  let result = $state.raw<Page>();
  let error = $state<string>();
  const initial = $derived(!position.offset && !search.trim());
  const page = $derived(initial ? axis.values : result);

  $effect(() => {
    result = undefined;
    error = undefined;
    const pin = runtime.catalogPin;
    if (!pin || initial) return;
    const offset = position.offset, field = index, group = source, text = search.trim();
    let current = true;
    const timer = setTimeout(() => {
      processValues(pin, field, group, text, offset).then(
        page => { if (current) result = page; },
        reason => { if (current) error = String(reason); },
      );
    }, text && !offset ? 120 : 0);
    return () => { current = false; clearTimeout(timer); };
  });

  // A saved selection may live outside the current search and page.
  const options = $derived.by(() => {
    const values = page?.entries ?? [];
    const extra = selected && !values.some(c => c.value === selected?.value);
    return menuChoices(extra && selected ? [selected, ...values] : values,
      id => axis.catalog ? runtime.localizedName(axis.catalog, id) : id);
  });
  const value = $derived(options.find(c => c.choice.value === selected?.value)?.id ?? "");
</script>

<div class="field">
  <label>{label}
    <select aria-label={label} {value} onchange={event => choose(options[event.currentTarget.selectedIndex - 1]?.choice)}>
      <option value="">{all}</option>
      {#each options as option}
        <option value={option.id}>{option.text}</option>
      {/each}
    </select>
  </label>
  {#if large}
    <input type="search" aria-label={"搜索" + label} placeholder={"搜索" + label}
      bind:value={search} oninput={() => position = { offset: 0 }} />
    {#if error}<small role="alert">{error}</small>
    {:else if !page}<small>读取中…</small>
    {:else if !page.matched}<small>没有匹配的选项</small>
    {:else}
      <CatalogPages label={label + "选项分页"} {position} count={page.entries.length} matched={page.matched}
        turn={next => position = next} />
    {/if}
  {/if}
</div>

<style>
  .field { display: grid; gap: 4px; align-content: start; min-width: 0; overflow-wrap: anywhere; }
  label { display: flex; gap: 6px; align-items: center; min-width: 0; }
  select, input { flex: 1; width: 100%; min-width: 0; font-size: inherit; }
  small { color: var(--muted); }
  [role=alert] { color: var(--warn); }
</style>
