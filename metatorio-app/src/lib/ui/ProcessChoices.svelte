<script lang="ts">
  import { untrack } from "svelte";
  import { indexProcesses, matchesProcess, processKey, processLabel, type ProcessOption } from "$lib/mechanics/processes";
  import { locationKey, locationLabel } from "$lib/mechanics/located";
  import { processFields } from "$lib/mechanics/process-picker";
  import type {
    ProcessSelection_Deserialize as Selection, ProcessValue_Serialize as Choice,
    ProcessPage_Serialize as Page, ProcessQuery_Deserialize as Query,
  } from "$lib/runtime/bindings";
  import { processPage } from "$lib/runtime/client";
  import ProcessAxis from "./ProcessAxis.svelte";
  import CatalogPages, { type Position } from "./CatalogPages.svelte";
  import type { ScopeAddress } from "$lib/runtime/scope";
  import { runtime } from "$lib/runtime/store.svelte.ts";
  import type { MechanicActions } from "$lib/mechanics/actions";
  import type { MechanicEntry } from "$lib/runtime/types";
  import HoverIcon from "./HoverIcon.svelte";
  import ProcessPreview from "./ProcessPreview.svelte";

  let { scope, entry, create, close }: { scope: ScopeAddress; close: () => void } & (
    {entry: MechanicEntry; create?: never} | {entry?: never; create: ReturnType<MechanicActions["beginProcess"]>}
  ) = $props();

  // A choice is one guarded edit. Filters only inspect complete catalog rows.
  const session = untrack(() => ({
    commands: runtime.mechanicCommands(scope, runtime.captureEdit(scope.project)),
    request: runtime.previewRequest(scope), catalog: runtime.catalogIndex, pin: runtime.catalogPin, generation: runtime.prototypeKey,
    owner: runtime.settingsOwner,
    location: entry?.location ?? create?.location,
    ambient: runtime.defaultLocation,
    id: entry?.id, create, key: entry?.mechanic.process, machine: entry?.mechanic.machine,
  }));
  const active = $derived(runtime.settingsOwner === session.owner && entry?.id === session.id
    && create === session.create
    && locationKey(entry ? entry.location : create?.replacing ? create.replacing.entry.location : runtime.locations.entries) === locationKey(session.location)
    && locationKey(runtime.defaultLocation) === locationKey(session.ambient)
    && runtime.prototypeKey === session.generation && runtime.catalogIndex === session.catalog);
  $effect(() => {
    if (!active) close();
  });

  const current = $derived(session.key && runtime.processes.lookup(session.key));
  const matches = $derived(current && matchesProcess(current, session.machine));
  const menu = session.catalog?.process_menu;
  const previewId = $props.id();
  let inspected = $state<string>();
  let last = $state<number>();
  let search = $state("");
  let position = $state.raw<Position>({ offset: 0 });
  let page = $state.raw<Page>();
  let error = $state<string>();

  // Derive the opening filters on the host, including a saved point
  // outside the first page. Editing a filter never changes the document.
  const empty: Selection = { source: null, picks: [] };
  let query = $state.raw<Query>({
    selection: empty, offset: 0, search: "",
    focus: session.key && session.machine ? { process: session.key, machine: session.machine } : null,
  });
  const labels = new Map<number, Choice>();
  const filters = $derived(query.focus && page ? page.selection : query.selection);
  const fields = $derived(menu ? processFields(menu, filters.source ?? null) : []);
  const recent = $derived(fields.find(f => f.index === last && filters.picks.some(([i]) => i === last)));
  const rows = $derived(indexProcesses(page?.entries ?? [], (kind, id) => runtime.localizedName(kind, id)).entries);

  $effect(() => {
    const pin = session.pin, read = query;
    page = undefined;
    error = undefined;
    if (!pin || !menu?.count || !active) return;
    let live = true;
    const timer = setTimeout(() => {
      processPage(pin, read).then(reply => {
        if (!live) return;
        if (read.focus) {
          const facets = reply.entries[0]?.facets;
          for (const [index, value] of reply.selection.picks) {
            const axis = menu.axes[index];
            const facet = axis.source == null ? undefined : facets?.find(f => f.key === axis.key);
            const label = axis.values.entries.find(c => c.value === value);
            labels.set(index, label ?? { value, text: facet?.text ?? null });
          }
        }
        page = reply;
      }, reason => { if (live) error = String(reason); });
    }, read.search && !read.offset ? 120 : 0);
    return () => { live = false; clearTimeout(timer); };
  });

  function refresh(selection: Selection, next: Position = { offset: 0 }, text = search) {
    inspected = undefined;
    position = next;
    query = { selection, search: text.trim(), offset: next.offset };
  }

  function chooseFilter(index: number, choice?: Choice) {
    const picks = filters.picks.filter(([i]) => i !== index);
    if (choice) {
      labels.set(index, choice);
      picks.push([index, choice.value]);
    }
    last = index;
    refresh({ source: filters.source ?? null, picks });
  }

  function reset(source: number | null, keep?: number) {
    last = undefined;
    search = "";
    refresh({ source, picks: filters.picks.filter(([i]) => i === keep) });
  }

  function choose(option: ProcessOption) {
    if (!active || !page) return;
    close();
    const { commands, id } = session;
    if (session.create) void session.create.choose(option);
    else if (id != null) void commands.setProcess(id, option.process).catch(() => {});
  }
</script>

<div class="picker">
  {#if session.key && current !== null && !matches}
    <div role="alert">
      {current ? "存档设备或品质与目录不匹配" : "当前目录不提供存档中的生产方式"} · {processLabel(session.key)}
      {#if session.machine} · {session.machine.id} ({session.machine.quality}){/if}
    </div>
  {/if}
  {#if menu?.count}
    <div class="filters">
      {#if menu.sources.length > 1}
        <label>来源
          <select aria-label="来源" value={filters.source == null ? "" : String(filters.source)}
            onchange={e => reset(e.currentTarget.value ? Number(e.currentTarget.value) : null)}>
            <option value="">全部</option>
            {#each menu.sources as source, i}
              <option value={String(i)}>{source.provider} @{source.revision}</option>
            {/each}
          </select>
        </label>
      {/if}
      {#each fields as { axis, index, label } (index)}
        <ProcessAxis {axis} {index} {label}
          selected={filters.picks.some(([i]) => i === index) ? labels.get(index) : undefined}
          choose={choice => chooseFilter(index, choice)} />
      {/each}
    </div>
    <div class="search">
      <input type="search" aria-label="搜索生产方式" placeholder="名称、物料、科技、参数、来源或 ID" bind:value={search}
        oninput={event => refresh(filters, undefined, event.currentTarget.value)} />
      {#if menu.sources.length > 1 && filters.source != null && filters.picks.length}
        <button class="btn ghost" onclick={() => reset(filters.source ?? null)}>同一来源</button>
      {/if}
      <button class="btn ghost" onclick={() => reset(null)}>全部组合</button>
      {#if page}<small>{page.matched} 项</small>{/if}
    </div>
    {#if error}
      <small role="alert">{error}</small>
    {:else if !page}
      <small>读取中…</small>
    {:else}
      <CatalogPages label="生产方式分页" {position} count={rows.length} matched={page.matched}
        turn={next => refresh(filters, next)} />
      <div class="choices">
        {#each rows as option, i (processKey(option.process))}
          {@const key = processKey(option.process)}
          {@const selected = session.key && key === processKey(session.key) && matchesProcess(option, session.machine)}
          {@const expanded = active && inspected === key}
          {@const misplaced = option.required_site && locationKey(option.required_site) !== locationKey(session.location ?? session.ambient)}
          {@const label = previewId + "-choice-" + i}
          <div class="mode">
            <button type="button" class="choice" disabled={selected || !!misplaced} title={processLabel(option.process)} onclick={() => choose(option)}>
              <HoverIcon type="entity" name={option.machine.id} size={24} quality={option.machine.quality} />
              <span id={label}>
                <strong>{option.caption}</strong>{selected ? "（当前）" : ""}
                <small>{runtime.localizedName("entity", option.machine.id)} · {runtime.localizedName("quality", option.machine.quality)} · {option.process.provider} @{option.process.revision}</small>
                {#if option.required_site}
                  <small>{misplaced ? "请先将地点设为" : "指定地点"} {locationLabel(option.required_site, (k,n) => runtime.localizedName(k,n))}</small>
                {/if}
                {#if option.required_technology}
                  <small>自动发现需要科技 {runtime.localizedName("technology", option.required_technology)}</small>
                {/if}
              </span>
            </button>
            <button type="button" class="btn ghost" aria-expanded={expanded} aria-describedby={label}
              aria-controls={expanded ? previewId : undefined}
              onclick={() => inspected = expanded ? undefined : key}>{expanded ? "收起" : "查看"}</button>
          </div>
          {#if expanded}
            <ProcessPreview id={previewId} request={session.request} option={option} location={session.location ?? null} />
          {/if}
        {:else}
          <small>没有符合条件的组合，请调整筛选或查看全部组合。</small>
          {#if recent}
            <button class="btn ghost" onclick={() => reset(filters.source ?? null, recent?.index)}>保留{recent.label}并清除其他条件</button>
          {/if}
        {/each}
      </div>
    {/if}
  {:else}
    <small>当前目录没有可用的生产方式。</small>
  {/if}
</div>

<style>
  .picker, .filters, .choices { display: grid; gap: 6px; min-width: 0; }
  .picker { margin-top: 4px; font-size: 12px; overflow-wrap: anywhere; }
  .filters { grid-template-columns: repeat(auto-fit, minmax(155px, 1fr)); }
  label, .search, .choice { display: flex; gap: 6px; align-items: center; }
  select, input { flex: 1; min-width: 0; font-size: inherit; }
  .choices { max-height: min(18rem, 44dvh); overflow: auto; }
  .mode { display: grid; grid-template-columns: minmax(0, 1fr) auto; gap: 4px; align-items: center; }
  .choice { min-width: 0; background: var(--panel-elev); padding: 6px; text-align: left; }
  .choice span { min-width: 0; overflow-wrap: anywhere; }
  .choice:hover:not(:disabled) { border-color: var(--accent); }
  small { display: block; color: var(--muted); }
</style>
