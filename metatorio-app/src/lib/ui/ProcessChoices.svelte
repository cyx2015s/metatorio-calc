<script lang="ts">
  import { untrack } from "svelte";
  import { indexProcesses, matchesProcess, processKey, processLabel, type ProcessOption } from "$lib/mechanics/processes";
  import { locationKey, locationLabel } from "$lib/mechanics/located";
  import { menuChoices, processFields, type QuickFilter } from "$lib/mechanics/process-picker";
  import type {
    ProcessSelection_Deserialize as Selection, ProcessValue_Serialize as Choice,
    ProcessPage_Serialize as Page, ProcessQuery_Deserialize as Query,
  } from "$lib/runtime/bindings";
  import { processPage } from "$lib/runtime/client";
  import ProcessAxis from "./ProcessAxis.svelte";
  import CatalogPages, { type Position } from "./CatalogPages.svelte";
  import { endpoints, installationSite, missingHost } from "$lib/mechanics/item-route";
  import RouteEndpoints from "./RouteEndpoints.svelte";
  import { runtime } from "$lib/runtime/store.svelte.ts";
  import type { MechanicActions, ProcessPlacement, Replacement } from "$lib/mechanics/actions";
  import type { Location, MechanicEntry } from "$lib/runtime/types";
  import HoverIcon from "./HoverIcon.svelte";
  import ProcessPreview from "./ProcessPreview.svelte";

  let { actions, kind, editing, replacing, close, initial }: {
    actions: MechanicActions; kind: MechanicEntry["mechanic"]["type"]; close: () => void;
    editing?: MechanicEntry; replacing?: Replacement; initial?: QuickFilter;
  } = $props();

  const session = untrack(() => {
    const scope = actions.commands.scope;
    const expected = replacing?.expected ?? runtime.captureEdit(scope.project);
    const source = editing ? {entry: editing, expected, title: editing.mechanic.process ? processLabel(editing.mechanic.process) : "生产方式"} : replacing;
    const intent = actions.beginProcess(kind, source, editing?.id);
    const saved = editing?.mechanic;
    const focus = saved?.process ? {
      process: saved.process,
      ...(saved.tile && {tile: saved.tile}),
      ...(saved.machine && {machine: saved.machine}),
      ...(saved.item && {item: saved.item}),
      ...(saved.peer && {peer: saved.peer}),
    } : null;
    return {
      request: runtime.previewRequest(scope), catalog: runtime.catalogIndex, pin: runtime.catalogPin, generation: runtime.prototypeKey,
      owner: runtime.settingsOwner, location: intent.location, choose: intent.choose,
      ambient: runtime.defaultLocation, source, initial, id: editing?.id, focus,
    };
  });
  const active = $derived(runtime.settingsOwner === session.owner && editing?.id === session.id
    && locationKey(editing ? editing.location : replacing ? replacing.entry.location : runtime.locations.entries) === locationKey(session.location)
    && locationKey(runtime.defaultLocation) === locationKey(session.ambient)
    && runtime.prototypeKey === session.generation && runtime.catalogIndex === session.catalog);
  $effect(() => {
    if (!active) close();
  });

  const current = $derived(session.focus && runtime.processes.lookup(session.focus.process));
  const matches = $derived(current && matchesProcess(current, session.focus?.machine));
  const menu = session.catalog?.process_menu;
  const previewId = $props.id();
  let inspected = $state.raw<{key: string} & ProcessPlacement>();
  let tile = $state(session.focus?.tile);
  const tiles = $derived.by(() => {
    const entries = session.catalog?.entries ?? [];
    const choices = entries.flatMap(({kind, name, tile}) => kind === "tile" && tile?.fluid
      ? [{value: name, text: runtime.localizedName("tile", name) + " → " + runtime.localizedName("fluid", tile.fluid)}] : []);
    return menuChoices(choices, id => id);
  });
  let last = $state<number>();
  let search = $state("");
  let position = $state.raw<Position>({ offset: 0 });
  let page = $state.raw<Page>();
  let error = $state<string>();

  // Derive the opening filters on the host, including a saved point
  // outside the first page. Editing a filter never changes the document.
  const first = session.initial;
  let query = $state.raw<Query>({
    selection: { source: null, picks: first ? [[first.index, first.choice.value]] : [] }, offset: 0, search: "",
    focus: session.focus,
  });
  const labels = new Map<number, Choice>(first ? [[first.index, first.choice]] : []);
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
        const first = reply.entries[0];
        if (first?.needs_tile && (reply.matched === 1 ||
          (read.focus && processKey(first.process) === processKey(read.focus.process)))) {
          configure(first, installationSite(first.required_site, session.location, session.ambient));
        }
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

  function inspect(option: ProcessOption, location?: Location) {
    const key = processKey(option.process);
    if (inspected?.key === key) {
      inspected = undefined;
      return;
    }
    if (option.needs_tile) {
      configure(option, location);
      return;
    }
    if (!option.route) {
      inspected = {key, location};
      return;
    }
    const source = session.source?.entry;
    const pair = endpoints(option.route, location, session.ambient, source?.mechanic.peer);
    // Replacement with no location keeps the original address.
    if (source?.location && !pair.location) pair.location = session.ambient;
    inspected = {key, ...pair};
  }

  function configure(option: Page["entries"][number], location?: Location) {
    if (option.tile) tile = option.tile;
    inspected = {key: processKey(option.process), location};
  }

  function choose(option: ProcessOption, placement: ProcessPlacement) {
    if (!active || !page) return;
    void session.choose(option, placement);
    close();
  }
</script>

<div class="picker">
  {#if session.focus && current !== null && !matches}
    <div role="alert">
      {current ? "存档设备或品质与目录不匹配" : "当前目录不提供存档中的生产方式"} · {processLabel(session.focus.process)}
      {#if session.focus?.machine} · {session.focus?.machine.id} ({session.focus?.machine.quality}){/if}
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
          {@const selected = session.focus && key === processKey(session.focus.process) && matchesProcess(option, session.focus?.machine)}
          {@const expanded = active && inspected?.key === key ? inspected : undefined}
          {@const site = expanded ? expanded.location : installationSite(option.required_site, session.location, session.ambient)}
          {@const configurable = option.needs_tile || !!option.route}
          {@const moves = locationKey(site) !== locationKey(session.location)}
          {@const label = previewId + "-choice-" + i}
          <div class="mode">
            <button type="button" class="choice" disabled={selected && !configurable && !moves} title={processLabel(option.process)}
              aria-expanded={configurable ? !!expanded : undefined} onclick={() => configurable ? inspect(option, site) : choose(option, {location: site})}>
              {#if option.machine}<HoverIcon type="entity" name={option.machine.id} size={24} quality={option.machine.quality} />{/if}
              <span id={label}>
                <strong>{option.caption}</strong>{#if selected && !moves}（当前{session.focus?.tile ? " · " + runtime.localizedName("tile", session.focus.tile) : ""}）{/if}
                <small>{#if option.machine}{runtime.localizedName("entity", option.machine.id)} · {runtime.localizedName("quality", option.machine.quality)} · {/if}{#if option.route}物品运输 · {:else if option.needs_tile}按地格配置 · {/if}{option.process.provider} @{option.process.revision}</small>
                {#if !option.route && (option.required_site || moves)}
                  <small>{moves ? "同时改到" : "指定地点"} {locationLabel(site ?? session.ambient, (k,n) => runtime.localizedName(k,n))}</small>
                {/if}
                {#if option.required_technology}
                  <small>自动发现需要科技 {runtime.localizedName("technology", option.required_technology)}</small>
                {/if}
              </span>
            </button>
            <button type="button" class="btn ghost" aria-expanded={!!expanded} aria-describedby={label}
              aria-controls={expanded ? previewId : undefined}
              onclick={() => inspect(option, site)}>{expanded ? "收起" : configurable ? "配置" : "查看"}</button>
          </div>
          {#if expanded?.peer && option.route}
            {@const ends = {location: site, peer: expanded.peer}}
            <div class="configure" id={previewId}>
              <RouteEndpoints route={option.route} {ends} installed={!!option.machine} inherit={!session.source?.entry.location} change={pair => inspected = {key, ...pair}} />
              <button type="button" class="btn" disabled={missingHost(option.route, ends, session.ambient)}
                onclick={() => choose(option, ends)}>选择物品并试配</button>
            </div>
          {:else if expanded}
            {#if option.needs_tile}
              <label>抽取地格
                {#if tile}<HoverIcon type="tile" name={tile} size={20} />{/if}
                <select aria-label="抽取地格" value={tile ?? ""} onchange={e => tile = e.currentTarget.value || undefined}>
                  <option value="" disabled>{tiles.length ? "选择地格与产物" : "没有提供流体的地格"}</option>
                  {#each tiles as choice (choice.id)}
                    <option value={choice.id}>{choice.text}</option>
                  {/each}
                </select>
              </label>
            {/if}
            {#if !option.required_site}
              <label>安装地点
                <select value={locationKey(site)} onchange={e => {
                  const location = runtime.selectableSites.find(p => locationKey(p) === e.currentTarget.value);
                  if (location || !session.source?.entry.location) inspected = {key, location};
                }}>
                  {#if !session.source?.entry.location}<option value="">跟随默认</option>{/if}
                  {#each runtime.selectableSites as p (locationKey(p))}
                    <option value={locationKey(p)}>{locationLabel(p, (k,n) => runtime.localizedName(k,n))}</option>
                  {/each}
                </select>
              </label>
            {/if}
            {#if !option.needs_tile || tile}
              {#key JSON.stringify([locationKey(site), option.needs_tile && tile])}
                <ProcessPreview id={previewId} request={session.request} {option} location={site ?? null}
                  tile={option.needs_tile ? tile : undefined}
                  apply={option.needs_tile ? {
                    label: session.source ? "应用工作点" : "添加工作点",
                    chosen: !!selected && !moves && session.focus?.tile === tile,
                    run: () => choose(option, {location: site, tile}),
                  } : undefined} />
              {/key}
            {/if}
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
  .configure { display: grid; gap: 8px; padding: 6px 8px; border-left: 2px solid var(--line-strong); }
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
