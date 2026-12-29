<script lang="ts">
  import { untrack } from "svelte";
  import { matchesProcess, processKey, processLabel, type ProcessOption } from "$lib/mechanics/processes";
  import { normalizeSearch } from "$lib/rich-text";
  import type { MechanicScope } from "$lib/runtime/mechanic-commands";
  import { runtime } from "$lib/runtime/store.svelte.ts";
  import type { MechanicEntry } from "$lib/runtime/types";
  import HoverIcon from "./HoverIcon.svelte";

  let { scope, entry, close }: { scope: MechanicScope; entry?: MechanicEntry; close: () => void } = $props();

  // A choice is one guarded edit. Filters only inspect complete catalog rows.
  const session = untrack(() => ({
    commands: runtime.mechanicCommands(scope, runtime.captureEdit(scope.project)),
    owner: runtime.settingsOwner, location: runtime.universeAddLocation,
    id: entry?.id, key: entry?.mechanic.process, machine: entry?.mechanic.machine,
  }));
  $effect(() => {
    if (runtime.settingsOwner !== session.owner || entry?.id !== session.id) close();
  });

  const fields = [
    ["mode", "工作方式"], ["tile", "地格"], ["machine", "设备"], ["quality", "品质"],
  ] as const;
  function values(option?: ProcessOption) {
    if (!option) return { mode: "", tile: "", machine: "", quality: "" };
    return {
      mode: JSON.stringify([option.process.provider, option.process.revision, option.title]),
      tile: JSON.stringify(option.tile), machine: option.machine.id, quality: option.machine.quality,
    };
  }
  const current = $derived(session.key && runtime.processes.get(processKey(session.key)));
  const matches = $derived(current && matchesProcess(current, session.machine));
  let filters = $state(untrack(() => values(matches ? current : undefined)));
  let search = $state("");
  let limit = $state(40);
  const catalog = $derived.by(() => {
    const choices = { mode: new Map<string, string>(), tile: new Map<string, string>(),
      machine: new Map<string, string>(), quality: new Map<string, string>() };
    const titles = new Map<string, number>();
    // A tile's native fluid is a search alias, not a claim about the output of the process.
    const aliases = new Map<string, string>();
    for (const { kind, name, tile } of runtime.catalogIndex?.entries ?? []) {
      if (kind === "tile" && tile?.fluid) aliases.set(name, tile.fluid + " " + runtime.localizedName("fluid", tile.fluid));
    }
    const rows = Array.from(runtime.processes, ([key, option]) => {
      const value = values(option);
      const machine = runtime.localizedName("entity", value.machine);
      const quality = runtime.localizedName("quality", value.quality);
      const source = option.process.provider + " @" + option.process.revision;
      choices.mode.set(value.mode, option.title + " · " + source);
      choices.tile.set(value.tile, option.tile ? runtime.localizedName("tile", option.tile) : "无地格");
      choices.machine.set(value.machine, machine);
      choices.quality.set(value.quality, quality);
      const title = [option.caption, machine, quality, source].join(" · ");
      titles.set(title, (titles.get(title) ?? 0) + 1);
      const text = normalizeSearch([title, value.machine, value.quality, option.tile,
        option.tile && aliases.get(option.tile), processLabel(option.process)].join(" "));
      return { key, option, value, machine, quality, source, title, text };
    });
    return { choices, rows, titles };
  });
  const tokens = $derived(search.trim().split(/\s+/).map(token => normalizeSearch(token)).filter(Boolean));
  const rows = $derived(catalog.rows.filter(({ value, text }) =>
    fields.every(([field]) => !filters[field] || value[field] === filters[field])
    && tokens.every(token => text.includes(token))));

  function choose({ process }: ProcessOption) {
    close();
    const { commands, id, location } = session;
    const result = id == null
      ? commands.addMechanic({ kind: "process", fields: [{ "set-process": process }] }, location)
      : commands.setProcess(id, process);
    void result.catch(() => {}); // runtime.lastError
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
      {#each fields as [field, label]}
        {#if catalog.choices[field].size > 1}
          <label>{label}
            <select aria-label={label} bind:value={filters[field]}>
              <option value="">全部</option>
              {#each catalog.choices[field] as [id, name]}
                <option value={id}>{name}</option>
              {/each}
            </select>
          </label>
        {/if}
      {/each}
    </div>
    <div class="search">
      <input type="search" aria-label="搜索生产方式" placeholder="名称、来源或 ID" bind:value={search} />
      <button class="btn ghost" onclick={() => { filters = values(); search = ""; }}>全部组合</button>
      <small>{rows.length} 项</small>
    </div>
    <div class="choices">
      {#each rows.slice(0, limit) as row (row.key)}
        {@const selected = matches && row.option === current}
        <button class="choice" disabled={selected} title={processLabel(row.option.process)} onclick={() => choose(row.option)}>
          <HoverIcon type="entity" name={row.value.machine} size={24} quality={row.value.quality} />
          <span>
            <strong>{row.option.caption}</strong>{selected ? "（当前）" : ""}
            <small>{row.machine} · {row.quality} · {row.source}</small>
            {#if (catalog.titles.get(row.title) ?? 0) > 1}
              <small>{row.option.process.id}</small>
            {/if}
          </span>
        </button>
      {:else}
        <small>没有符合条件的组合，请调整筛选或查看全部组合。</small>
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
  .choice { min-width: 0; background: var(--panel-elev); padding: 6px; text-align: left; }
  .choice:hover:not(:disabled) { border-color: var(--accent); }
  small { display: block; color: var(--muted); }
</style>
