<script lang="ts">
  import ParameterGroup from "./GameArguments.svelte";
  import type { Value } from "$lib/runtime/game-bindings";

  let { schema, label, changed, disabled = false, edit = false, hidden = false, nested = false }: {
    schema: Value;
    label: string;
    changed: (dirty: boolean) => void;
    disabled?: boolean;
    edit?: boolean;
    hidden?: boolean;
    nested?: boolean;
  } = $props();

  // One level of closed parameter groups is safe to render in a command.
  // Patch editors keep explicit {} distinct from omission and null.
  // Unknown schemas and unions still use the original text.
  function object(value: Value | undefined) {
    return value && typeof value === "object" && !Array.isArray(value) ? value : null;
  }
  function kind(rule: Value) {
    const type = object(rule)?.type;
    const simple = Array.isArray(type) ? type.filter(t => t !== "null") : [type];
    return simple.length === 1 ? simple[0] : undefined;
  }
  // String constants are transported exactly, including the empty string.
  // Unknown unions and numeric enums remain available in the raw editor.
  function choices(field: ReturnType<typeof object>) {
    if (kind(field) !== "string") return null;
    if (Array.isArray(field?.oneOf) && field.oneOf.length) {
      const result: Array<{ value: string; label: string }> = [];
      for (const variant of field.oneOf) {
        const choice = object(variant);
        if (typeof choice?.const !== "string") return null;
        result.push({ value: choice.const, label: typeof choice.title === "string" ? choice.title : choice.const });
      }
      return result;
    }
    if (Array.isArray(field?.enum) && field.enum.length && field.enum.every(v => typeof v === "string")) {
      return field.enum.map(value => ({ value, label: value }));
    }
    return null;
  }
  // Only a known flat object can be reduced to a list of fields. In
  // particular, additionalProperties:false still allows patternProperties.
  // null uses the complete JSON text. [] means a closed, empty object.
  const namedObject = new Set([
    "$schema", "$id", "$defs", "title", "description", "default", "examples",
    "type", "properties", "required", "additionalProperties",
  ]);
  const fields = $derived.by(() => {
    const root = object(schema);
    if (root?.type !== "object" || Object.keys(root).some(key => !namedObject.has(key)) ||
        (root.additionalProperties !== undefined && typeof root.additionalProperties !== "boolean")) return null;
    const names = object(root.properties === undefined ? {} : root.properties);
    const required = root.required === undefined ? [] : root.required;
    if (!names || !Array.isArray(required) ||
        required.some(key => typeof key !== "string" || !Object.hasOwn(names, key))) return null;
    const entries = Object.entries(names);
    if (!entries.length && root.additionalProperties !== false) return null;
    const mandatory = new Set(required);
    return entries.map(([key, rule]) => {
      const field = object(rule);
      return {
        key, kind: kind(rule),
        group: !edit && !nested && field?.type === "object" && field.additionalProperties === false
          && object(field.properties) && Object.keys(field).every(k => namedObject.has(k)) ? rule : undefined,
        label: typeof field?.title === "string" ? field.title : key,
        note: typeof field?.description === "string" ? field.description : "",
        required: mandatory.has(key),
        choices: choices(field),
        defaultChoice: typeof field?.default === "string" ? field.default : undefined,
        initial: edit && (typeof field?.default === "string" || typeof field?.default === "boolean")
          ? String(field.default) : undefined,
        defaultFalse: field?.default === false,
      };
    });
  });
  let values = $state<Array<string | undefined>>([]);
  const groups: Record<number, { argumentText(): string } | undefined> = {};
  let raw = $state("{}");
  let editingRaw = $state(false);

  const dirty = $derived(raw !== "{}" || values.some(value => value !== undefined));

  function build() {
    const entries: string[] = [];
    for (const [index, field] of (fields ?? []).entries()) {
      if (field.group) {
        const text = groups[index]?.argumentText() ?? "{}";
        if (field.required || text !== "{}") entries.push(JSON.stringify(field.key) + ": " + text);
        continue;
      }
      const value = values[index] ?? field.initial;
      if (value === undefined || (edit && !field.required && value === field.initial)) continue;
      // Changing a choice to the empty string may restore automatic selection.
      if (value === "" && !(field.kind === "string" && (edit || field.choices))) continue;
      const text = field.kind === "string" ? JSON.stringify(value) : value;
      // Check just the boundaries of each token, so one field cannot set
      // another. Never convert a number to a JS Number for transmission.
      try { JSON.parse(text); }
      catch { throw new Error(field.label + " 需要一个完整的 JSON 值"); }
      entries.push(JSON.stringify(field.key) + ": " + text);
    }
    return "{" + entries.join(", ") + "}";
  }

  export function argumentText(): string {
    return editingRaw || !fields ? raw : build();
  }

  function set(index: number, value: string | undefined) {
    const field = fields?.[index];
    // An empty string may be a real operation such as removing a link.
    // Only an absent key leaves the value untouched in a patch editor.
    values[index] = value === field?.initial || (value === "" && field?.kind !== "string")
      ? undefined : value;
    changed(dirty);
  }

  function switchView() {
    // Keep the form draft and any hand-edited raw input separate. Switching
    // views must not round-trip large integers or erase invalid JSON.
    editingRaw = !editingRaw;
    changed(dirty);
  }
</script>

{#if !hidden && fields?.length !== 0}
  <fieldset {disabled}>
    <legend>{label}</legend>
    {#if fields && !nested}
      <button type="button" class="btn ghost mode" disabled={edit && dirty} onclick={switchView}>
        {editingRaw ? "返回表单草稿" : "用独立 JSON 草稿"}
      </button>
      {#if edit && dirty}
        <small>请先应用修改或还原草稿，再切换编辑方式。</small>
      {/if}
    {/if}
    {#if editingRaw || !fields}
      <textarea aria-label={label + " JSON"} rows="4" spellcheck="false" value={raw}
        oninput={e => { raw = e.currentTarget.value; changed(dirty); }}></textarea>
      {#if edit && dirty}
        <button type="button" class="btn ghost reset" onclick={() => { raw = "{}"; changed(false); }}>还原 JSON 草稿</button>
      {/if}
    {/if}
    {#if fields}
      {#each fields as field, i (field.key)}
        {#if field.group}
          <div hidden={editingRaw} data-field={field.key}>
            <ParameterGroup nested bind:this={groups[i]} schema={field.group} label={field.label} {disabled} {changed} />
            {#if field.note}<small>{field.note}</small>{/if}
          </div>
        {:else if !editingRaw}
        <div class="entry">
          <label data-field={field.key}>
            {#if field.kind === "boolean" && (field.defaultFalse || field.initial !== undefined)}
              <span><input type="checkbox" checked={(values[i] ?? field.initial) === "true"}
                onchange={e => set(i, String(e.currentTarget.checked))} /> {field.label}</span>
            {:else}
              <span>{field.label}{field.required ? " *" : ""}</span>
              {#if field.choices}
                {@const optional = !edit && !field.required}
                {@const unavailable = field.defaultChoice !== undefined && !field.choices.some(c => c.value === field.defaultChoice)}
                <select value={values[i] ?? field.initial}
                  onchange={e => set(i, optional && e.currentTarget.selectedIndex === 0 ? undefined : e.currentTarget.value)}>
                  {#if unavailable && (edit || optional)}
                    <!-- An author can expose a retired value for repair. It is
                         never a replacement option, even when the key is "". -->
                    <option disabled={edit} value={field.initial}>已不可用，请重选 · 旧值 {JSON.stringify(field.defaultChoice)}</option>
                  {:else if optional}
                    <option value={undefined}>{field.defaultChoice === undefined ? "未指定" : "默认 · " + field.defaultChoice}</option>
                  {:else if field.initial === undefined && values[i] === undefined}
                    <option disabled value={undefined}>请选择…</option>
                  {/if}
                  {#each field.choices as choice}
                    <option value={choice.value}>{choice.label}</option>
                  {/each}
                </select>
              {:else if field.kind === "boolean"}
                <select value={values[i] ?? ""} onchange={e => set(i, e.currentTarget.value)}>
                  <option value="">未指定</option><option value="true">是</option><option value="false">否</option>
                </select>
              {:else}
                <input type="text" value={values[i] ?? field.initial ?? ""} spellcheck="false"
                  placeholder={field.kind === "string" ? "文本" : field.kind === "integer" ? "整数" :
                    field.kind === "number" ? "数值" : "JSON"}
                  oninput={e => set(i, e.currentTarget.value)} />
              {/if}
            {/if}
            {#if field.note}<small>{field.note}</small>{/if}
          </label>
          {#if edit && values[i] !== undefined}
            <div class="restore">
              {#if values[i] === "" && !field.choices}<small>将提交空文本</small>{/if}
              <button type="button" class="btn ghost reset" aria-label={"还原" + field.label}
                onclick={() => set(i, undefined)}>还原</button>
            </div>
          {:else if edit && field.kind === "string" && !field.choices && field.initial === undefined}
            <button type="button" class="btn ghost reset" aria-label={"清空" + field.label}
              onclick={() => set(i, "")}>清空</button>
          {/if}
        </div>
        {/if}
      {/each}
    {/if}
    {#if !nested}<details>
      <summary>查看参数定义</summary>
      <pre>{JSON.stringify(schema, null, 2)}</pre>
    </details>{/if}
  </fieldset>
{/if}

<style>
  fieldset { display: grid; gap: 8px; min-width: 0; padding: 10px 12px; border: 1px solid var(--line); border-radius: 7px; }
  legend { font-weight: 600; }
  label { display: grid; gap: 4px; overflow-wrap: anywhere; }
  label span { display: flex; align-items: center; gap: 5px; }
  textarea, input[type="text"], select { width: 100%; min-width: 0; box-sizing: border-box; }
  input[type="text"], textarea, pre { font: 12px/1.55 var(--mono); }
  textarea { resize: vertical; }
  summary { cursor: pointer; }
  small, details { font-size: 12px; color: var(--muted); }
  pre { max-height: 220px; overflow: auto; white-space: pre-wrap; overflow-wrap: anywhere; }
  .mode { justify-self: start; font-size: 12px; }
  .entry { min-width: 0; display: grid; gap: 2px; }
  .restore { display: flex; align-items: center; gap: 8px; justify-content: end; }
  .reset { font-size: 12px; justify-self: end; padding: 3px 6px; }
</style>
