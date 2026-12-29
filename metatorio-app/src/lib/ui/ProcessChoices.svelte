<script lang="ts">
  import { untrack } from "svelte";
  import { matchesProcess, processKey, processLabel, type ProcessOption } from "$lib/mechanics/processes";
  import { locationKey } from "$lib/mechanics/located";
  import { processMenu } from "$lib/mechanics/process-picker";
  import type { MechanicScope } from "$lib/runtime/mechanic-commands";
  import { runtime } from "$lib/runtime/store.svelte.ts";
  import type { MechanicEntry, MechanicKind } from "$lib/runtime/types";
  import HoverIcon from "./HoverIcon.svelte";
  import ProcessPreview from "./ProcessPreview.svelte";

  let { scope, entry, create, close }: { scope: MechanicScope; close: () => void } & (
    {entry: MechanicEntry; create?: never} | {entry?: never; create: MechanicKind}
  ) = $props();

  // A choice is one guarded edit. Filters only inspect complete catalog rows.
  const session = untrack(() => ({
    commands: runtime.mechanicCommands(scope, runtime.captureEdit(scope.project)),
    request: runtime.previewRequest(scope), catalog: runtime.catalogIndex, generation: runtime.prototypeKey,
    owner: runtime.settingsOwner,
    location: scope.kind === "universe" ? entry?.location ?? runtime.universeAddLocation : undefined,
    id: entry?.id, create, key: entry?.mechanic.process, machine: entry?.mechanic.machine,
  }));
  const active = $derived(runtime.settingsOwner === session.owner && entry?.id === session.id
    && create === session.create
    && (scope.kind !== "universe" || locationKey(entry ? entry.location : runtime.universeAddLocation) === locationKey(session.location))
    && runtime.prototypeKey === session.generation && runtime.catalogIndex === session.catalog);
  $effect(() => {
    if (!active) close();
  });

  const current = $derived(session.key && runtime.processes.get(processKey(session.key)));
  const matches = $derived(current && matchesProcess(current, session.machine));
  const catalog = $derived(processMenu(runtime.processes, runtime.catalogIndex?.process_menu, (kind, id) => runtime.localizedName(kind, id)));
  const previewId = $props.id();
  let inspected = $state<string>();
  let filters = $state.raw<Record<string, string>>(untrack(() => catalog.initial(matches ? current : undefined)));
  let last = $state<string>();
  let search = $state("");
  let limit = $state(40);
  const fields = $derived(catalog.visible(filters));
  const rows = $derived(catalog.matching(filters, search));
  const recent = $derived(fields.find(f => f.id === last && filters[f.id]));

  function chooseFilter(id: string, value: string) {
    inspected = undefined;
    // A different provider has its own vocabulary and physical choices.
    filters = id === "source" ? {source: value} : {...filters, [id]: value};
    last = id;
    limit = 40;
  }

  function reset(id?: string) {
    inspected = undefined;
    filters = id ? {source: filters.source ?? "", [id]: filters[id]} : {};
    last = undefined;
    search = "";
    limit = 40;
  }

  function choose({ process }: ProcessOption) {
    if (!active) return;
    close();
    const { commands, id, location } = session;
    if (session.create) {
      void commands.addMechanic({ kind: session.create, fields: [{ select: { role: "process", value: process } }] }, location)
        .catch(() => {}); // runtime.lastError
    } else if (id != null) {
      void commands.setProcess(id, process).catch(() => {});
    }
  }
</script>

<div class="picker">
  {#if session.key && !matches}
    <div role="alert">
      {current ? "存档设备或品质与目录不匹配" : "当前目录不提供存档中的生产方式"} · {processLabel(session.key)}
      {#if session.machine} · {session.machine.id} ({session.machine.quality}){/if}
    </div>
  {/if}
  {#if catalog.rows.length}
    <div class="filters">
      {#each fields as field (field.id)}
        <label>{field.label}
          <select aria-label={field.label} value={filters[field.id] ?? ""}
            onchange={event => chooseFilter(field.id, event.currentTarget.value)}>
            <option value="">全部</option>
            {#each field.choices as choice}
              <option value={choice.id}>{choice.text}</option>
            {/each}
          </select>
        </label>
      {/each}
    </div>
    <div class="search">
      <input type="search" aria-label="搜索生产方式" placeholder="名称、物料、科技、参数、来源或 ID" bind:value={search}
        oninput={() => inspected = undefined} />
      {#if filters.source && fields.some(f => f.id !== "source" && filters[f.id])}
        <button class="btn ghost" onclick={() => reset("source")}>同一来源</button>
      {/if}
      <button class="btn ghost" onclick={() => reset()}>全部组合</button>
      <small>{rows.length} 项</small>
    </div>
    <div class="choices">
      {#each rows.slice(0, limit) as row, i (row.key)}
        {@const selected = matches && row.option === current}
        {@const expanded = active && inspected === row.key}
        {@const label = previewId + "-choice-" + i}
        <div class="mode">
          <button type="button" class="choice" disabled={selected} title={processLabel(row.option.process)} onclick={() => choose(row.option)}>
            <HoverIcon type="entity" name={row.option.machine.id} size={24} quality={row.option.machine.quality} />
            <span id={label}>
              <strong>{row.option.caption}</strong>{selected ? "（当前）" : ""}
              <small>{row.machine} · {row.quality} · {row.source}</small>
              {#if row.option.required_technology}
                <small>自动发现需要科技 {runtime.localizedName("technology", row.option.required_technology)}</small>
              {/if}
            </span>
          </button>
          <button type="button" class="btn ghost" aria-expanded={expanded} aria-describedby={label}
            aria-controls={expanded ? previewId : undefined}
            onclick={() => inspected = expanded ? undefined : row.key}>{expanded ? "收起" : "查看"}</button>
        </div>
        {#if expanded}
          <ProcessPreview id={previewId} request={session.request} option={row.option} location={session.location ?? null} />
        {/if}
      {:else}
        <small>没有符合条件的组合，请调整筛选或查看全部组合。</small>
        {#if recent}
          <button class="btn ghost" onclick={() => reset(recent?.id)}>保留{recent.label}并清除其他条件</button>
        {/if}
      {/each}
      {#if rows.length > limit}
        <button class="btn ghost" onclick={() => limit += 40}>显示更多</button>
      {/if}
    </div>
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
