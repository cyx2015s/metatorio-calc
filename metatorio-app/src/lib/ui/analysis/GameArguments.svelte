<script lang="ts">
  import type { Value } from "$lib/runtime/bindings";

  let { schema, label, changed, disabled = false, edit = false }: {
    schema: Value;
    label: string;
    changed: () => void;
    disabled?: boolean;
    edit?: boolean;
  } = $props();

  // A convenience editor for named scalar fields. Keep unknown documents,
  // unions, tuples and compound values as JSON text. The plugin owns validation.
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
  const root = $derived(object(schema));
  const fields = $derived.by(() => {
    const names = object(root?.properties);
    if (root?.type !== "object" || !names) return null;
    return Object.entries(names).map(([key, rule]) => {
      const field = object(rule);
      return {
        key, kind: kind(rule),
        label: typeof field?.title === "string" ? field.title : key,
        note: typeof field?.description === "string" ? field.description : "",
        required: Array.isArray(root?.required) && root.required.includes(key),
        choices: choices(field),
        initial: edit && (typeof field?.default === "string" || typeof field?.default === "boolean")
          ? String(field.default) : undefined,
        defaultFalse: field?.default === false,
      };
    });
  });
  const empty = $derived(root?.type === "object" && root.additionalProperties === false &&
    !root.properties && !root.anyOf && !root.oneOf && !root.allOf && !root.$ref);
  let values = $state<string[]>([]);
  let raw = $state("{}");
  let editingRaw = $state(false);

  function build() {
    const entries: string[] = [];
    for (const [index, field] of (fields ?? []).entries()) {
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
    return empty ? "{}" : editingRaw || !fields ? raw : build();
  }

  function set(index: number, value: string) {
    values[index] = value;
    changed();
  }

  function switchView() {
    // Keep the form draft and any hand-edited raw input separate. Switching
    // views must not round-trip large integers or erase invalid JSON.
    editingRaw = !editingRaw;
    changed();
  }
</script>

{#if !empty}
  <fieldset {disabled}>
    <legend>{label}</legend>
    {#if fields}
      <button type="button" class="btn ghost mode" onclick={switchView}>
        {editingRaw ? "返回表单草稿" : "用独立 JSON 草稿"}
      </button>
    {/if}
    {#if editingRaw || !fields}
      <textarea aria-label={label + " JSON"} rows="4" spellcheck="false" value={raw}
        oninput={e => { raw = e.currentTarget.value; changed(); }}></textarea>
    {:else}
      {#each fields as field, i (field.key)}
        <label data-field={field.key}>
          {#if field.kind === "boolean" && (field.defaultFalse || field.initial !== undefined)}
            <span><input type="checkbox" checked={(values[i] ?? field.initial) === "true"}
              onchange={e => set(i, String(e.currentTarget.checked))} /> {field.label}</span>
          {:else}
            <span>{field.label}{field.required ? " *" : ""}</span>
            {#if field.choices}
              <select value={values[i] ?? field.initial} onchange={e => set(i, e.currentTarget.value)}>
                {#if field.initial === undefined && values[i] === undefined}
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
      {/each}
    {/if}
    <details>
      <summary>查看参数定义</summary>
      <pre>{JSON.stringify(schema, null, 2)}</pre>
    </details>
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
</style>
