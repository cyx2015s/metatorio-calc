<script lang="ts">
  import { onDestroy, tick } from "svelte";
  import { SvelteMap } from "svelte/reactivity";
  import type { Worksheet, SheetGroup, SheetHint, SheetRow, RowEdit } from "$lib/runtime/game-bindings";
  import SheetPicker from "./SheetPicker.svelte";

  let { sheet, disabled, changed, submit }: {
    sheet: Worksheet;
    disabled: boolean;
    changed: (pending: boolean) => void;
    submit: (edits: RowEdit[]) => void;
  } = $props();

  // Controls belong to this mounted sheet. Only edited rows carry state.
  // A group's own slot holds its pending insert, distinct from all saved rows.
  const drafts = new SvelteMap<SheetGroup | SheetRow, {edit: RowEdit; invalid: string}>();
  const expanded = new SvelteMap<string, boolean>();
  let container: HTMLDivElement;
  let focus = $state.raw<SheetHint>();
  let together = $state(false);
  let composing = $state(false);
  let timer: ReturnType<typeof setTimeout> | undefined;
  const invalid = $derived(composing || [...drafts.values()].some(d => !!d.invalid));

  export function reset() {
    clearTimeout(timer);
    drafts.clear();
    focus = undefined;
    together = composing = false;
  }
  // Hidden tabs and confirmation dialogs keep the draft, never a queued write.
  $effect(() => { if (disabled) clearTimeout(timer); });
  onDestroy(() => clearTimeout(timer));

  function stage(key: SheetGroup | SheetRow, edit: RowEdit, invalid = "") {
    clearTimeout(timer);
    drafts.set(key, {edit, invalid});
    changed(true);
  }

  function discard(key?: SheetGroup | SheetRow) {
    clearTimeout(timer);
    if (key) drafts.delete(key);
    else reset();
    changed(drafts.size > 0);
  }

  function start(group: SheetGroup, initial: Record<string,string> = {}) {
    const values = Object.fromEntries(group.fields.map(f => [f.id, initial[f.id] ?? f.initial]));
    stage(group, {kind:"set",group:group.id,row:null,values}, validate(group, values));
  }

  export async function reveal(hint: SheetHint) {
    if (disabled || drafts.size) return;
    const group = sheet.groups.find(g => g.id === hint.group);
    if (!group) return;
    expanded.set(group.id,true);
    focus = hint;
    if (hint.row == null && group.add) start(group, hint.initial);
    await tick();
    if (focus !== hint || disabled) return;
    const record = container?.querySelector<HTMLElement>("[data-focus]");
    record?.scrollIntoView({block:"nearest"});
    const control = (hint.row == null && record?.querySelector("input"))
      || record?.querySelector<HTMLElement>("input,select,button");
    control?.focus({preventScroll:true});
  }

  function validate(group: SheetGroup, values: Record<string,string>) {
    for (const field of group.fields) {
      const value = values[field.id];
      if (field.optional && value === "") continue;
      if (field.input.kind === "choice") {
        if (!sheet.lists[field.input.list]?.some(c => c.value === value)) return "请选择" + field.title;
      } else if (!value?.trim() || !Number.isFinite(Number(value))) return "请输入有效的" + field.title;
    }
    return "";
  }

  function apply() {
    clearTimeout(timer);
    if (disabled || invalid || !drafts.size) return;
    submit([...drafts.values()].map(d => d.edit));
  }

  // An explicit batch or insert can never be accepted by a save shortcut.
  export function takeAutoEdit() {
    if (together || disabled || invalid || drafts.size !== 1) return;
    const draft = drafts.values().next().value?.edit;
    if (draft?.kind !== "set" || draft.row == null) return;
    clearTimeout(timer);
    return draft;
  }

  function update(group: SheetGroup, row: SheetRow | null, field: string, value: string, instant: boolean) {
    if (disabled) return;
    const key = row ?? group;
    const current = drafts.get(key)?.edit;
    const values = {...(current?.kind === "set" ? current.values : row?.values),[field]:value};
    const issue = validate(group,values);
    stage(key, {kind:"set",group:group.id,row:row?.id ?? null,values}, issue);
    if (!row || together || composing || issue) return;
    if (instant) apply();
    else timer = setTimeout(apply, 350);
  }

  function remove(group: SheetGroup, row: SheetRow) {
    const edit: RowEdit = {kind:"remove",group:group.id,row:row.id};
    if (together) stage(row,edit);
    else submit([edit]);
  }
</script>

{#snippet record(group: SheetGroup, row: SheetRow | null)}
  {@const key = row ?? group}
  {@const current = drafts.get(key)}
  {@const removing = current?.edit.kind === "remove"}
  {@const frozen = disabled || removing || (!together && drafts.size > 0 && !current)}
  {@const values = current?.edit.kind === "set" ? current.edit.values : row?.values}
  <div class="record" data-row={row?.id ?? ""} class:staged={together && current != null}
    data-focus={focus?.group === group.id && focus.row === (row?.id ?? null) ? "" : undefined}>
    {#if row?.title}<strong>{row.title}</strong>{/if}
    <div class="fields">
      {#each group.fields as field (field.id)}
        {@const value = values?.[field.id] ?? field.initial}
        <div class="cell" class:wide={field.input.kind === "choice"} data-cell={field.id}>
          <span>{field.title}</span>
          {#if field.input.kind === "choice"}
            <SheetPicker label={field.title} choices={sheet.lists[field.input.list] ?? []}
              disabled={frozen} {value} choose={choice => update(group,row,field.id,choice,true)} />
          {:else}
            <div class="number">
              <input type="text" inputmode="decimal" autocomplete="off" aria-label={field.title}
                placeholder={field.optional ? "可留空" : ""} disabled={frozen} {value}
                oncompositionstart={() => { composing = true; clearTimeout(timer); }}
                oncompositionend={event => {
                  composing = false;
                  update(group,row,field.id,event.currentTarget.value,false);
                }}
                oninput={event => update(group,row,field.id,event.currentTarget.value,false)}
                onkeydown={event => {
                  if (event.isComposing || composing || !current) return;
                  if (event.key === "Enter" && !together) { event.preventDefault(); apply(); }
                  if (event.key === "Escape") { event.preventDefault(); discard(key); }
                }} />
              <small>{field.input.unit}</small>
            </div>
          {/if}
        </div>
      {/each}
      {#if row?.removable && !current}
        <button type="button" class="btn ghost remove" disabled={frozen}
          title="移除此行" aria-label={"移除" + group.title + " · " + (row.title || row.id)}
          onclick={() => remove(group,row)}>×</button>
      {/if}
    </div>
    {#if current}
      {#if current.invalid}<span class="invalid" role="alert">{current.invalid}</span>{/if}
      <div class="actions">
        {#if !together}
          <button class="btn" disabled={disabled || invalid} onclick={apply}>{row ? "应用" : "确认添加"}</button>
        {:else if removing}
          <span class="invalid">将移除此行</span>
        {/if}
        <button class="btn ghost" {disabled} onclick={() => discard(key)}>{removing ? "保留此行" : "放弃这行修改"}</button>
      </div>
    {/if}
  </div>
{/snippet}

<div class="sheet" bind:this={container}>
  <div class="batch" class:active={together}>
    {#if together}
      <button class="btn primary" disabled={disabled || invalid || !drafts.size} onclick={apply}>
        应用全部修改（{drafts.size}）</button>
      <button class="btn ghost" {disabled} onclick={() => discard()}>{drafts.size ? "放弃全部" : "返回逐行编辑"}</button>
    {:else}
      <button class="btn ghost" {disabled} onclick={() => { clearTimeout(timer); together = true; }}
        title="同时调整多行，一次应用、一次撤销">一起修改</button>
      <small>可同时改多行</small>
    {/if}
  </div>
  {#each sheet.groups as group (group.id)}
    {@const open = expanded.get(group.id) ?? group.expanded}
    <section data-group={group.id} aria-label={group.title}>
      <button class="fold" aria-expanded={open} disabled={!together && [...drafts.values()].some(d => d.edit.group === group.id)}
        onclick={() => expanded.set(group.id,!open)}>
        <span>{group.title}</span>
        {#if group.add}<small>{group.rows.length}</small>{/if}
        <span class="arrow">{open ? "−" : "+"}</span>
      </button>
      {#if open}
        {#if group.description}<p>{group.description}</p>{/if}
        {#each group.rows as row (row.id)}
          {@render record(group, row)}
        {/each}
        {#if drafts.has(group)}
          {@render record(group, null)}
        {:else if group.add}
          <button class="btn ghost add" disabled={disabled || (!together && drafts.size > 0)} onclick={() => start(group)}>＋ {group.add}</button>
        {/if}
      {/if}
    </section>
  {/each}
</div>

<style>
  .sheet { display: grid; min-width: 0; }
  .batch { display:flex; gap:7px; padding:6px 0; align-items:center; flex-wrap:wrap; }
  .batch.active { position:sticky; top:0; z-index:2; background:var(--panel); }
  .record[data-focus], .record.staged { border-color:var(--accent); }
  section { min-width: 0; border-top: 1px solid var(--line); }
  .fold { display: flex; align-items: center; gap: 10px; width: 100%; font-size: 14px;
    padding: 11px 1px; text-align:left; font-weight: 600; color: var(--text); background: transparent;
    border: none; cursor: pointer; }
  .fold small { padding: 1px 5px; background: var(--panel-elev); border-radius: 4px; }
  .arrow { margin-inline-start:auto; }
  p, small, .cell > span { color: var(--muted); font-size: 12px; }
  p { margin: 0 0 8px; line-height: 1.5; }
  .record { background: var(--panel-elev); border: 1px solid var(--line); padding: 9px;
    border-radius: 7px; margin-bottom: 7px; min-width: 0; }
  .record strong { display: block; font-size: 13px; margin-bottom: 6px; }
  .fields, .actions, .number { display: flex; align-items: flex-start; gap: 7px; }
  .fields { flex-wrap: wrap; }
  .cell { display: grid; min-width: 0; gap: 4px; flex: 1 1 102px; }
  .cell.wide { flex: 2 1 135px; }
  .cell:has(:global([aria-expanded="true"])) { flex-basis: 100%; }
  .number { align-items: center; gap: 4px; }
  .number small { white-space: nowrap; }
  input { width: 100%; min-width: 0; font-variant-numeric: tabular-nums; }
  .invalid { font-size: 12px; color: var(--warn); }
  .actions { margin-top: 8px; }
  .add { margin-bottom: 9px; }
  .remove { margin-top: 19px; padding-inline: 6px; }
</style>
