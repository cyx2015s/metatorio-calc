<script lang="ts">
  import { onDestroy } from "svelte";
  import type { Worksheet, SheetGroup, SheetRow, RowEdit } from "$lib/runtime/game-bindings";
  import SheetPicker from "./SheetPicker.svelte";

  let { sheet, disabled, changed, submit }: {
    sheet: Worksheet;
    disabled: boolean;
    changed: (pending: boolean) => void;
    submit: (edit: RowEdit) => void;
  } = $props();

  type Draft = Extract<RowEdit, { kind:"set" }>;
  let draft = $state.raw<Draft>();
  let timer: ReturnType<typeof setTimeout> | undefined;
  let invalid = $state("");
  let expanded = $state<Record<string,boolean>>({});

  export function reset() {
    clearTimeout(timer);
    draft = undefined;
    invalid = "";
  }
  // Hidden tabs and confirmation dialogs keep the draft, never a queued write.
  $effect(() => { if (disabled) clearTimeout(timer); });
  onDestroy(() => clearTimeout(timer));

  function editing(group: SheetGroup, row: SheetRow | null) {
    return draft?.group === group.id && draft?.row === (row?.id ?? null);
  }

  function start(group: SheetGroup) {
    const values = Object.fromEntries(group.fields.map(f => [f.id, f.initial]));
    draft = {kind:"set",group:group.id,row:null,values};
    changed(true);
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

  function apply(group: SheetGroup) {
    clearTimeout(timer);
    if (!draft || disabled) return;
    invalid = validate(group, draft.values);
    if (!invalid) submit(draft);
  }

  // Ctrl+S may land inside the numeric debounce window. Only an existing,
  // valid auto-applying row can be flushed without an explicit confirmation.
  export function takeAutoEdit() {
    if (draft?.row == null || invalid || disabled) return;
    clearTimeout(timer);
    return draft;
  }

  function update(group: SheetGroup, row: SheetRow | null, field: string, value: string, instant: boolean) {
    clearTimeout(timer);
    if (disabled) return;
    const source = editing(group,row) ? draft?.values : row?.values;
    const values = {...source,[field]:value};
    draft = {kind:"set",group:group.id,row:row?.id ?? null,values};
    changed(true);
    invalid = validate(group,values);
    // Inserting a record requires an explicit submit: leaving a partial
    // purchase or a default price must never change a plan.
    if (!row || invalid) return;
    if (instant) apply(group);
    else timer = setTimeout(() => apply(group), 350);
  }
</script>

{#snippet record(group: SheetGroup, row: SheetRow | null)}
  {@const current = editing(group,row)}
  {@const frozen = disabled || (!!draft && !current)}
  {@const values = current ? draft?.values : row?.values}
  <div class="record" data-row={row?.id ?? ""}>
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
                oninput={event => update(group,row,field.id,event.currentTarget.value,false)}
                onkeydown={event => {
                  if (event.isComposing || !current) return;
                  if (event.key === "Enter") { event.preventDefault(); apply(group); }
                  if (event.key === "Escape") { event.preventDefault(); reset(); changed(false); }
                }} />
              <small>{field.input.unit}</small>
            </div>
          {/if}
        </div>
      {/each}
      {#if row?.removable && !current}
        <button type="button" class="btn ghost remove" disabled={frozen}
          title="移除此行" aria-label={"移除" + group.title + " · " + (row.title || row.id)}
          onclick={() => submit({kind:"remove", group:group.id,row:row.id})}>×</button>
      {/if}
    </div>
    {#if current}
      {#if invalid}<span class="invalid" role="alert">{invalid}</span>{/if}
      <div class="actions">
        <button class="btn" disabled={disabled || !!invalid} onclick={() => apply(group)}>{row ? "应用" : "确认添加"}</button>
        <button class="btn ghost" {disabled} onclick={() => { reset(); changed(false); }}>放弃这行修改</button>
      </div>
    {/if}
  </div>
{/snippet}

<div class="sheet">
  {#each sheet.groups as group (group.id)}
    {@const open = expanded[group.id] ?? group.expanded}
    <section data-group={group.id} aria-label={group.title}>
      <button class="fold" aria-expanded={open} disabled={draft?.group === group.id}
        onclick={() => expanded[group.id] = !open}>
        <span>{group.title}</span>
        {#if group.add}<small>{group.rows.length}</small>{/if}
        <span class="arrow">{open ? "−" : "+"}</span>
      </button>
      {#if open}
        {#if group.description}<p>{group.description}</p>{/if}
        {#each group.rows as row (row.id)}
          {@render record(group, row)}
        {/each}
        {#if editing(group,null)}
          {@render record(group, null)}
        {:else if group.add}
          <button class="btn ghost add" disabled={disabled || !!draft} onclick={() => start(group)}>＋ {group.add}</button>
        {/if}
      {/if}
    </section>
  {/each}
</div>

<style>
  .sheet { display: grid; min-width: 0; }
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
