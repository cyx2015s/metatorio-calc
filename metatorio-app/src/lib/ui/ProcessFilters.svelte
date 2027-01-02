<script lang="ts">
  import { processSource } from "$lib/runtime/games.svelte";
  import { runtime } from "$lib/runtime/store.svelte";
  import { processCoverage } from "$lib/runtime/client";
  import ProcessAxis from "./ProcessAxis.svelte";
  import type { ProcessFilter_Serialize as Filter } from "$lib/runtime/bindings";
  import { planningSources, inspectFilters, editFilter } from "$lib/mechanics/planning-filters";

  type Guard = ReturnType<typeof runtime.captureEdit>;
  let { saved, commit }: {
    saved: Filter[];
    commit: (next: Filter[], expected: Guard) => Promise<unknown>;
  } = $props();

  function begin() {
    const owner = runtime.settingsOwner;
    const project = runtime.selectedProjectId;
    return project == null ? null : {
      owner, version: runtime.publicationVersion, catalog: runtime.prototypeKey,
      expected: runtime.captureEdit(project),
    };
  }
  type Draft = NonNullable<ReturnType<typeof begin>> & { rules: Filter[] };
  let draft = $state.raw<Draft | null>(null);
  let saving = $state(false);
  let heading = $state<HTMLElement>();
  let controls = $state<HTMLDivElement>();

  // The draft buttons disappear on success or discard. Keep keyboard
  // navigation inside the dialog unless the user has already moved on.
  function finish() {
    draft = null;
    const active = document.activeElement;
    if (active === document.body || controls?.contains(active)) {
      heading?.focus({preventScroll:true});
    }
  }
  const groups = $derived(planningSources(runtime.catalogIndex?.process_menu));
  const rules = $derived(draft?.rules ?? saved);
  let response = $state.raw<Awaited<ReturnType<typeof processCoverage>>>();
  let error = $state<string>();
  $effect(() => {
    const pin = runtime.catalogPin, requested = rules;
    error = undefined;
    response = undefined;
    if (!pin || !requested.length) {
      response = requested.map(() => null);
      return;
    }
    let live = true;
    processCoverage(pin, requested).then(
      rows => { if (live) response = rows; },
      reason => { if (live) error = String(reason); },
    );
    return () => { live = false; };
  });
  const result = $derived(inspectFilters(groups, rules, response));
  const stale = $derived(draft && (draft.owner !== runtime.settingsOwner ||
    draft.version !== runtime.publicationVersion || draft.catalog !== runtime.prototypeKey));
  const blocked = $derived(saving || runtime.busy || runtime.autoPlanning);
  const impossible = $derived(!response || result.current.some(row => row.count === 0));

  function change(next: Filter[]) {
    if (stale || blocked) return;
    const edit = draft ?? begin();
    if (edit) draft = { ...edit, rules: next };
  }

  async function apply() {
    if (!draft || stale || blocked || impossible || result.unavailable.length) return;
    const write = draft;
    saving = true;
    try {
      const receipt = await commit(write.rules, write.expected);
      if (receipt && draft === write) finish();
    } finally { saving = false; }
  }
</script>

{#if groups.length || rules.length || draft}
  <section aria-label="工作点限制">
    <strong tabindex="-1" bind:this={heading}>工作点限制</strong>
    <p>只筛选自动规划生成的生产方式。各条件须在同一个工作点上成立，数量按目录统计，尚未筛选科技和地点。</p>
    {#if stale && !saving}
      <p role="alert">项目或目录已更新。本次选择尚未提交，请重新读取后再选。</p>
    {:else}
      {#if error}<p role="alert">读取工作点失败 · {error}</p>{/if}
      {#each result.unavailable as rule}
        <div class="missing">
          <span role="alert">当前目录无法使用 {rule.provider} @{rule.revision} · {JSON.stringify(rule.facets)}</span>
          <button class="btn ghost" disabled={blocked} onclick={() => change(rules.filter(r => r !== rule))}>清除此限制</button>
        </div>
      {/each}
      {#each result.current as { source, selectors, count, incompatible } (source)}
        {#if !incompatible}
          <fieldset disabled={blocked}>
            <legend>{processSource(source)}</legend>
            {#each selectors as { axis, index, selected, label } (axis.key)}
              <ProcessAxis {axis} {index} {label} {selected} all="不限"
                choose={choice => change(editFilter(rules, source, axis.key, choice?.value ?? null))} />
            {/each}
            {#if count == null}
              <small>查询中…</small>
            {:else if count}
              <small>符合 {count} / {source.count} 个工作点</small>
            {:else}
              <small role="alert">没有同时符合全部条件的工作点，请调整选择。</small>
            {/if}
          </fieldset>
        {/if}
      {/each}
    {/if}
    {#if draft}
      <div class="controls" bind:this={controls}>
        <button class="btn ghost" disabled={saving} onclick={finish}>{stale ? "重新读取" : "撤销选择"}</button>
        <button class="btn primary" disabled={blocked || !!stale || impossible || !!result.unavailable.length} onclick={apply}>应用工作点限制</button>
      </div>
    {/if}
  </section>
{/if}

<style>
  section { padding-block: 12px; margin-block: 10px; border-block: 1px solid var(--line); }
  p, small { color: var(--muted); font-size: 12px; margin: 5px 0; }
  fieldset { display: grid; grid-template-columns: repeat(auto-fit, minmax(min(154px, 100%), 1fr));
    gap: 6px 12px; min-width: 0; padding: 6px 12px; margin: 8px 0;
    border: 1px solid var(--line); border-radius: var(--radius); }
  legend, .missing { overflow-wrap: anywhere; min-width: 0; }
  fieldset small { grid-column: 1 / -1; }
  .missing, .controls { display: flex; gap: 6px; align-items: center; justify-content: flex-end; margin-top: 8px; }
  .missing .btn { flex-shrink: 0; }
  [role="alert"] { color: var(--warn); }
</style>
