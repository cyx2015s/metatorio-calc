<script module lang="ts">
  import type { DualVar, Location, Suggestion } from "$lib/runtime/types";
  import type { MechanicScope } from "$lib/runtime/mechanic-commands";

  import type { EditGuard, runtime as Store } from "$lib/runtime/store.svelte";
  export type SuggestionsState = {
    owner: typeof Store.settingsOwner;
    expected: EditGuard;
    contextId: string;
    flow: DualVar;
    location?: Location;
    scope: MechanicScope;
    items: Suggestion[];
    loading: boolean;
  };
</script>

<script lang="ts">
  import { runtime } from "$lib/runtime/store.svelte.ts";
  import { mechanicKindLabels, mechanicPrimary } from "$lib/mechanics/presentation";
  import { locationKey } from "$lib/mechanics/located";
  import type { MechanicEntry } from "$lib/runtime/types";
  import FlowRef from "$lib/ui/FlowRef.svelte";
  import HoverIcon from "$lib/ui/HoverIcon.svelte";
  import LocationIcon from "./LocationIcon.svelte";
  import { createBackdropClose } from "$lib/ui/modal-backdrop";

  let {
    suggestions = $bindable<SuggestionsState | null>(null),
    existingMechanics = [],
  }: {
    suggestions: SuggestionsState | null;
    existingMechanics?: MechanicEntry[];
  } = $props();

  const suggestionsBackdrop = createBackdropClose(() => (suggestions = null));

  let query = $state("");
  const searchable = $derived((suggestions?.items.length ?? 0) > 10);
  const matches = $derived.by(() => {
    const items = suggestions?.items ?? [];
    const text = query.trim().toLowerCase();
    if (!text) return items;
    return items.filter(({kind, name}) =>
      name.toLowerCase().includes(text) || suggestionName(kind, name).toLowerCase().includes(text));
  });

  function focusDialog(node: HTMLElement) {
    const previous = document.activeElement;
    node.querySelector("button")?.focus({preventScroll: true});
    function wrapTab(event: KeyboardEvent) {
      if (event.key !== "Tab") return;
      const controls = node.querySelectorAll<HTMLElement>('button:enabled, input:enabled, [tabindex="0"]');
      const first = controls[0], last = controls[controls.length - 1];
      if (document.activeElement === (event.shiftKey ? first : last)) {
        event.preventDefault();
        (event.shiftKey ? last : first)?.focus();
      }
    }
    node.addEventListener("keydown", wrapTab);
    return { destroy() {
      node.removeEventListener("keydown", wrapTab);
      if (previous instanceof HTMLElement && previous.isConnected) previous.focus({preventScroll: true});
    }};
  }

  let addedKeys = $state<Set<string>>(new Set());
  let pendingKey = $state<string | null>(null);
  function sameCatalog(request: SuggestionsState, now: EditGuard) {
    return runtime.settingsOwner === request.owner
      && runtime.effectiveContextId === request.contextId
      && now.session === request.expected.session
      && now.context_generation === request.expected.context_generation;
  }
  $effect(() => {
    if (!suggestions || suggestions.loading) {
      query = "";
      addedKeys = new Set();
      pendingKey = null;
    }
  });

  $effect(() => {
    if (!suggestions) return;
    // The same catalog ID can be rebound without a document edit.
    void runtime.publicationVersion;
    const now = runtime.captureEdit(suggestions.scope.project);
    if (!sameCatalog(suggestions, now) || (!pendingKey && now.revision !== suggestions.expected.revision)) {
      suggestions = null;
    }
  });

  function recipeQuality(candidate: Suggestion) {
    return candidate.initial["set-recipe"]?.quality;
  }
  function candidateKey(candidate: Suggestion): string {
    // A recipe can consume and produce the same item at different grades.
    return JSON.stringify([candidate.kind, candidate.name, recipeQuality(candidate)]);
  }

  function mechanicMatchesCandidate(entry: MechanicEntry, candidate: Suggestion): boolean {
    const targetLoc = suggestions?.location;
    if (targetLoc && entry.location && locationKey(entry.location) !== locationKey(targetLoc)) {
      return false;
    }
    const m = entry.mechanic;
    if (m.type !== candidate.kind) return false;
    const primary = mechanicPrimary(m);
    const grade = recipeQuality(candidate);
    return primary.name === candidate.name && (grade == null || primary.quality === grade);
  }

  function isExisting(candidate: Suggestion): boolean {
    return existingMechanics.some((entry) => mechanicMatchesCandidate(entry, candidate));
  }

  async function addCandidate(candidate: Suggestion) {
    const request = suggestions;
    const key = candidateKey(candidate);
    if (!request || pendingKey || addedKeys.has(key)) return;
    pendingKey = key;
    try {
      const commands = runtime.mechanicCommands(request.scope, request.expected);
      const id = await commands.addMechanic(candidate.kind, candidate.initial, request.location);
      if (suggestions !== request) return;
      const now = runtime.captureEdit(request.scope.project);
      if (id == null || !sameCatalog(request, now) || now.revision !== request.expected.revision + 1) {
        suggestions = null;
        return;
      }
      suggestions = { ...request, expected: now };
      addedKeys = new Set([...addedKeys, key]);
      pendingKey = null;
    } catch {
      if (suggestions === request) pendingKey = null;
      /* runtime.lastError 已展示 */
    }
  }

  function suggestionKindLabel(kind: string): string {
    return kind === "mining" ? "矿点" : mechanicKindLabels[kind] ?? kind;
  }

  function suggestionIcon(kind: string): { type: string; detailKind: string } {
    if (kind === "recipe") return { type: "recipe", detailKind: "recipe" };
    if (kind === "mining") return { type: "entity", detailKind: "resource" };
    if (kind === "item-fuel" || kind === "virtual-science") return { type: "item", detailKind: "item" };
    return { type: "entity", detailKind: kind };
  }

  function suggestionName(kind: string, name: string): string {
    return runtime.localizedName(suggestionIcon(kind).detailKind, name);
  }
</script>

{#if suggestions}
  <div class="backdrop low" role="button" tabindex="0" {...suggestionsBackdrop}>
    <div class="prefs-modal" class:searchable role="dialog" aria-modal="true" aria-label="供需建议" use:focusDialog>
      <div class="mini-title">
        供需建议
        {#if suggestions.location}<LocationIcon location={suggestions.location} size={22} />{/if}
        <FlowRef flow={suggestions.flow} grow nested />
        <button class="btn ghost" onclick={() => (suggestions = null)}>关闭</button>
      </div>
      {#if searchable}
        <input class="search" type="search" bind:value={query} placeholder="搜索名称或内部 ID" aria-label="搜索建议" />
      {/if}
      <span class="muted catalog-note">按原型目录推荐，未核对工厂的科技、地表和品质上限。</span>
      <div class="suggestion-list">
        {#if suggestions.loading}
          <span class="muted">生成中…</span>
        {:else if suggestions.items.length === 0}
          <span class="muted">没有找到与该流相关的候选机制</span>
        {:else if !matches.length}
          <span class="muted">没有匹配的机制</span>
        {:else}
          {@const sections = [
            { title: "产出该流", items: matches.filter((s) => s.role !== "consumer") },
            { title: "消耗该流", items: matches.filter((s) => s.role === "consumer") },
          ]}
          {#each sections as section (section.title)}
            {#if section.items.length > 0}
              <div class="prefs-title">{section.title}</div>
              <div class="prefs-list">
                {#each section.items as candidate (candidateKey(candidate))}
                  {@const grade = recipeQuality(candidate)}
                  {@const icon = suggestionIcon(candidate.kind)}
                  {@const key = candidateKey(candidate)}
                  {@const added = addedKeys.has(key)}
                  {@const pending = pendingKey === key}
                  {@const existed = !added && isExisting(candidate)}
                  <div class="prefs-item">
                    <HoverIcon
                      type={icon.type}
                      name={candidate.name}
                      size={22}
                      quality={grade}
                      detailKind={icon.detailKind}
                    />
                    <div class="prefs-content">
                      <div class="prefs-name" title={candidate.name}>
                        {suggestionName(candidate.kind, candidate.name)}
                        <span class="muted">（{suggestionKindLabel(candidate.kind)}）</span>
                      </div>
                      {#if grade && grade !== "normal"}
                        <div class="grade">配方品质 · {runtime.localizedName("quality", grade)}</div>
                      {/if}
                      {#if candidate.note}
                        <div class="muted catalog-note">{candidate.note}</div>
                      {/if}
                    </div>
                    {#if existed}
                      <span class="chip muted" title="当前工厂中已存在该机制">已存在</span>
                    {/if}
                    <button
                      class="btn"
                      class:on={added}
                      disabled={added || !!pendingKey}
                      title={added ? "已添加到当前工厂" : "添加该机制"}
                      onclick={() => addCandidate(candidate)}
                    >{pending ? "添加中…" : added ? "✓ 已添加" : "添加"}</button>
                  </div>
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
</style>
