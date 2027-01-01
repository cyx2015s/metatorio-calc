<script module lang="ts">
  import type { Resource, Suggestion } from "$lib/runtime/types";
  import type { ScopeAddress } from "$lib/runtime/scope";

  import type { EditGuard, runtime as Store } from "$lib/runtime/store.svelte";
  export type SuggestionsState = {
    owner: typeof Store.settingsOwner;
    expected: EditGuard;
    contextId: string;
    resource: Resource;
    scope: ScopeAddress;
  };
</script>

<script lang="ts">
  import { runtime } from "$lib/runtime/store.svelte.ts";
  import { suggest } from "$lib/runtime/client";
  import { factorioService } from "$lib/runtime/games.svelte";
  import ReferenceProvider from "./ReferenceProvider.svelte";
  import { existingSelections, mechanicKindLabels, suggestionView } from "$lib/mechanics/presentation";
  import TemplatePreview from "./TemplatePreview.svelte";
  import { resourceOf } from "$lib/flow-key";
  import { locationKey, locationLabel } from "$lib/mechanics/located";
  import { linkedStation, type Endpoints } from "$lib/mechanics/item-route";
  import RouteEndpoints from "./RouteEndpoints.svelte";
  import { indexProcesses, processLabel } from "$lib/mechanics/processes";
  import CatalogPages, { type Position } from "./CatalogPages.svelte";
  import type { MechanicEntry } from "$lib/runtime/types";
  import FlowRef from "$lib/ui/FlowRef.svelte";
  import HoverIcon from "$lib/ui/HoverIcon.svelte";
  import LocationIcon from "./LocationIcon.svelte";
  import { createBackdropClose, focusDialog } from "$lib/ui/modal-backdrop";
  import { iconTypeForKind } from "./icon-types";

  let {
    suggestions = $bindable<SuggestionsState | null>(null),
    existingMechanics = [],
  }: {
    suggestions: SuggestionsState | null;
    existingMechanics?: MechanicEntry[];
  } = $props();

  const suggestionsBackdrop = createBackdropClose(() => (suggestions = null));

  let query = $state("");
  const provider = $derived(factorioService("recommend").selected);
  const resource = $derived(suggestions?.resource);
  const resolved = $derived(resource && resourceOf(resource, runtime.defaultLocation));
  const contextId = $derived(suggestions?.contextId);
  let page = $state.raw<Awaited<ReturnType<typeof suggest>>>();
  let position = $state.raw<Position>({ offset: 0 });
  let loading = $state(false);
  let error = $state<string>();
  const names = $derived(indexProcesses(page?.processes ?? [], (kind, id) => runtime.localizedName(kind, id)));
  let edited = $state.raw(new Map<string, Endpoints>());
  const linked = $derived(linkedStation(resolved?.location, runtime.selectedProject?.planning?.orbital_links));
  const rows = $derived((page?.entries ?? []).map(({ordinal, suggestion: candidate}) => {
    // The project can offer different bindings after an insertion. Preserve
    // a duplicate's occurrence without carrying its edits to a new occupant.
    const key = JSON.stringify([ordinal,candidate.role,candidate.host,candidate.matched_end,candidate.preset]);
    const view = suggestionView(candidate, names,
      (kind, id) => runtime.localizedName(kind, id), {
        requested: resource?.location ?? undefined, ambient: runtime.defaultLocation, linked, edited: edited.get(key),
      });
    const { selection } = view;
    const label = selection
      ? [selection.mode, selection.name && runtime.localizedName(selection.catalog, selection.name)].filter(Boolean).join(" · ")
      : candidate.name;
    const choice = candidate.preset.fields.find(f => f.select?.role === "process")?.select;
    const process = choice?.role === "process" ? choice.value : undefined;
    const named = candidate.name !== selection?.name && (!process || candidate.name !== processLabel(process));
    return { key, candidate, label, named, ...view };
  }));
  const existing = $derived(existingSelections(existingMechanics, rows.map(row => row.selection), runtime.defaultLocation));
  const searchable = $derived(!!query || (page?.total ?? 0) > 10);

  let addedItems = $state.raw(new Set<string>());
  let pendingItem = $state<string | null>(null);
  let trial = $state.raw<Suggestion | null>(null);
  function sameCatalog(request: SuggestionsState, now: EditGuard) {
    return runtime.settingsOwner === request.owner
      && runtime.effectiveContextId === request.contextId
      && now.session === request.expected.session
      && now.context_generation === request.expected.context_generation;
  }
  // Advancing the edit guard after an insertion keeps this list intact.
  // Replacing the query or provider discards even late replies from A → B → A.
  $effect(() => {
    void resource;
    void contextId;
    void provider;
    void runtime.catalogPin;
    query = "";
    position = { offset: 0 };
    addedItems = new Set();
    edited = new Map();
    pendingItem = null;
  });

  $effect(() => {
    trial = null;
    error = undefined;
    loading = false;
    const pin = runtime.catalogPin;
    const source = provider?.id, requested = resolved;
    const active = suggestions;
    if (!active || !requested || !contextId || !source || !pin || pin.context_id !== contextId) {
      page = undefined;
      return;
    }
    const text = query.trim(), { offset } = position;
    const request = {...active.expected, scope: active.scope.target};
    loading = true;
    let live = true;
    const timer = setTimeout(() => {
      suggest(pin, request, requested, source, text, offset).then(
        rows => { if (live) { page = rows; loading = false; } },
        reason => { if (live) { error = String(reason); loading = false; } },
      );
    }, text && !offset ? 120 : 0);
    return () => { live = false; clearTimeout(timer); };
  });

  $effect(() => {
    if (!suggestions) return;
    // The same catalog ID can be rebound without a document edit.
    void runtime.publicationVersion;
    const now = runtime.captureEdit(suggestions.scope.project);
    if (!sameCatalog(suggestions, now) || (pendingItem == null && now.revision !== suggestions.expected.revision)) {
      suggestions = null;
    }
  });

  async function addCandidate({key, candidate, location, preset}: (typeof rows)[number]) {
    const request = suggestions;
    if (!request || loading || !page?.entries.some(e => e.suggestion === candidate)
        || pendingItem != null || addedItems.has(key)) return;
    pendingItem = key;
    try {
      const commands = runtime.mechanicCommands(request.scope, request.expected);
      const id = await commands.addMechanic(preset, location);
      if (suggestions !== request) return;
      const now = runtime.captureEdit(request.scope.project);
      if (id == null || !sameCatalog(request, now) || now.revision !== request.expected.revision + 1) {
        suggestions = null;
        return;
      }
      trial = null;
      suggestions = { ...request, expected: now };
      addedItems = new Set([...addedItems, key]);
      pendingItem = null;
    } catch {
      if (suggestions === request) pendingItem = null;
      /* runtime.lastError 已展示 */
    }
  }

</script>

{#if suggestions}
  <div class="backdrop low" role="button" tabindex="0" {...suggestionsBackdrop}>
    <div class="prefs-modal" class:searchable role="dialog" aria-modal="true" aria-label="供需建议" use:focusDialog>
      <div class="mini-title">
        供需建议
        {#if resolved?.location}<LocationIcon location={resolved.location} size={22} />{/if}
        <FlowRef flow={suggestions.resource.flow} dimensions={suggestions.resource.dimensions} grow nested />
        <button class="btn ghost" onclick={() => (suggestions = null)}>关闭</button>
      </div>
      <ReferenceProvider capability="recommend" label="推荐来源" disabled={pendingItem != null} />
      {#if searchable}
        <input class="search" type="search" bind:value={query} oninput={() => position = { offset: 0 }} placeholder="搜索名称或内部 ID" aria-label="搜索建议" />
      {/if}
      <span class="muted catalog-note">按原型目录推荐，未核对工厂的科技、地表和品质上限。</span>
      {#if page && !loading && !error}
        <CatalogPages label="供需建议分页" {position} count={rows.length} matched={page.matched}
          turn={next => position = next} />
      {/if}
      <div class="suggestion-list">
        {#if !provider}
          <span class="muted">请选择推荐来源。</span>
        {:else if loading}
          <span class="muted">生成中…</span>
        {:else if error}
          <span role="alert">读取建议失败 · {error}</span>
        {:else if !page}
          <span class="muted">当前没有可用的游戏目录。</span>
        {:else if !page.total}
          <span class="muted">没有找到与该流相关的候选机制</span>
        {:else if !rows.length}
          <span class="muted">没有匹配的机制</span>
        {:else}
          {@const sections = [
            { title: "产出该流", items: rows.filter(({candidate}) => candidate.role === "producer") },
            { title: "消耗该流", items: rows.filter(({candidate}) => candidate.role === "consumer") },
            { title: "其他建议", items: rows.filter(({candidate}) => !["producer", "consumer"].includes(candidate.role)) },
          ]}
          {#each sections as section (section.title)}
            {#if section.items.length > 0}
              <div class="prefs-title">{section.title}</div>
              <div class="prefs-list">
                {#each section.items as row (row.candidate)}
                  {@const { key, candidate, selection, label, named, details, unavailable } = row}
                  {@const added = addedItems.has(key)}
                  {@const pending = pendingItem === key}
                  {@const issue = row.issue}
                  <div class="prefs-item">
                    {#if selection?.name}
                      <HoverIcon type={iconTypeForKind(selection.catalog)} detailKind={selection.catalog}
                        name={selection.name} size={22} quality={selection.quality} />
                    {/if}
                    <div class="prefs-content">
                      <div class="prefs-name" class:mode={!!selection?.mode} title={candidate.name}>
                        {named ? candidate.name : label}
                        <span class="muted">（{mechanicKindLabels[candidate.preset.kind] ?? candidate.preset.kind}）</span>
                      </div>
                      {#if row.route && row.ends}
                        <RouteEndpoints route={row.route} ends={row.ends} installed={!!row.machine} locked={row.locked} pending={row.pending} disabled={added || pendingItem != null}
                          change={value => { trial = null; edited = new Map(edited).set(key, value); }} />
                      {/if}
                      {#if issue}
                        <div class="catalog-note">{issue}</div>
                      {:else if unavailable}
                        <div class="muted catalog-note">生产方式不可用</div>
                      {:else if details}
                        <div class="muted catalog-note">{details}</div>
                      {:else if !selection}
                        <div class="muted catalog-note">空白草稿</div>
                      {/if}
                      {#if selection && named}
                        <div class="muted catalog-note">选择 · {label}{selection.name ? "（" + selection.name + "）" : ""}</div>
                      {/if}
                      {#if selection?.quality}
                        <div class="grade">{selection.label}品质 · {runtime.localizedName("quality", selection.quality)}</div>
                      {/if}
                      {#if !row.route && locationKey(row.location ?? runtime.defaultLocation) !== locationKey(resolved?.location)}
                        <div class="catalog-note">添加地点 · {row.location ? locationLabel(row.location, (k,n) => runtime.localizedName(k,n)) : "跟随默认"}</div>
                      {/if}
                      {#if candidate.note}
                        <div class="muted catalog-note">{candidate.note}</div>
                      {/if}
                    </div>
                    {#if !added && selection && existing.has(selection.key)}
                      <span class="chip muted" title="当前位置已有同类机制采用了建议中明确指定的设置">已存在</span>
                    {/if}
                    {#if !issue && !unavailable && !added}
                      <button class="btn ghost" aria-expanded={trial === candidate}
                        onclick={() => trial = trial === candidate ? null : candidate}>试配</button>
                    {/if}
                    <button
                      class="btn"
                      class:on={added}
                      disabled={!!issue || unavailable || added || pendingItem != null}
                      title={issue || (added ? "已添加到当前工厂" : "添加该机制")}
                      onclick={() => addCandidate(row)}
                    >{pending ? "添加中…" : added ? "✓ 已添加" : "添加"}</button>
                  </div>
                  {#if trial === candidate}
                    <TemplatePreview template={row.preset} scope={suggestions.scope}
                      expected={suggestions.expected} location={row.location} />
                  {/if}
                {/each}
              </div>
            {/if}
          {/each}
        {/if}
      </div>
    </div>
  </div>
{/if}

<style>
  .backdrop {
    position: fixed;
    z-index: 50;
    inset: 0;
    display: grid;
    place-items: center;
    padding: 24px;
    background: var(--backdrop);
    backdrop-filter: blur(6px);
  }

  .backdrop.low {
    z-index: 30;
  }

  .prefs-modal {
    width: min(460px, 100%);
    max-height: min(720px, calc(100vh - 48px));
    min-width: 0;
    display: flex;
    flex-direction: column;
    gap: 10px;
    padding: 12px 16px;
    overflow: hidden;
    background: var(--panel);
    border: 1px solid var(--line-strong);
    border-radius: var(--radius);
    box-shadow: var(--shadow-strong);
  }

  .prefs-modal.searchable { height: min(640px, calc(100dvh - 48px)); }
  .mini-title {
    display: flex;
    align-items: center;
    gap: 6px;
    padding-bottom: 10px;
    border-bottom: 1px solid var(--line);
    font-size: 13.5px;
    font-weight: 700;
    letter-spacing: 0.02em;
  }

  .mini-title .btn { flex: none; }
  .search {
    flex: none;
    min-height: 32px;
    padding: 0 8px;
    border: 1px solid var(--line-strong);
    border-radius: var(--radius-sm);
    color: var(--text);
    background: var(--input-bg);
    font: inherit;
  }
  .suggestion-list {
    min-height: 0;
    overflow-y: auto;
    overscroll-behavior: contain;
  }

  .prefs-title {
    margin: 4px 0;
    color: var(--muted);
    font-size: 12px;
    font-weight: 700;
    letter-spacing: 0.1em;
    text-transform: uppercase;
  }

  .prefs-list {
    display: grid;
    gap: 2px;
    min-width: 0;
  }

  .prefs-item {
    min-width: 0;
    display: flex;
    align-items: center;
    gap: 8px;
    padding: 3px 4px;
    border: 1px solid transparent;
    border-radius: var(--radius-sm);
    transition: background var(--transition-fast), border-color var(--transition-fast);
  }

  .prefs-item:hover {
    background: var(--card-hover);
    border-color: var(--line);
  }

  .prefs-content {
    flex: 1 1 auto;
    min-width: 0;
  }
  .catalog-note, .grade {
    font-size: 11.5px;
    line-height: 1.5;
    overflow-wrap: anywhere;
  }
  .prefs-name {
    min-width: 0;
    overflow: hidden;
    font-size: 11.5px;
    text-overflow: ellipsis;
    white-space: nowrap;
  }
  .prefs-name.mode {
    white-space: normal;
    overflow-wrap: anywhere;
  }
</style>
