<script lang="ts">
  import { diagnosticFrom } from "$lib/diagnostic";
  import type { InspectionAction, InspectionControl } from "$lib/runtime/bindings";
  import { runtime, type EditGuard } from "$lib/runtime/store.svelte";
  import { commitToggle } from "./edit-guard";

  let { control, owned, value }: { control: InspectionControl; owned: boolean; value: string } = $props();
  // The panel is keyed by this address, including the workspace session.
  const owner = runtime.settingsOwner;
  const local = owner.target != null;
  const source = $derived(local ? (owned ? "本厂覆盖" : "继承项目") : (owned ? "项目设置" : "插件默认"));
  let pending = $state(false);
  let error = $state("");
  let base = $state.raw<EditGuard>();
  let draft = $state("");

  function edit() {
    if (owner.project == null || owner !== runtime.settingsOwner) return;
    base = runtime.captureEdit(owner.project);
    draft = value;
    error = "";
  }

  function close() {
    base = undefined;
    draft = error = "";
  }

  async function send(action: InspectionAction) {
    const { project, target } = owner;
    if (pending || project == null || owner !== runtime.settingsOwner) return;
    const field = control.field;
    if (!runtime.inspectionCatalog.some(c => c.field === field)) return;
    pending = true;
    error = "";
    try {
      await runtime.send({ scope: "inspection", action: { project, target, field, action } },
        base ?? runtime.captureEdit(project));
      close();
    } catch (e) {
      error = diagnosticFrom(e).message;
    } finally {
      pending = false;
    }
  }
</script>

<fieldset disabled={pending}>
  <legend title={control.field}>{control.label}</legend>
  <span class:owned>{source}</span>
  {#if base}
    <textarea rows="3" aria-label={control.label + " JSON"} spellcheck="false" bind:value={draft}></textarea>
    <button class="btn" onclick={() => send({ set: { json: draft } })}>应用</button>
    <button class="btn" onclick={close}>放弃草稿</button>
  {:else}
    {#if control.editor === "toggle"}
      <label>
        <input type="checkbox" aria-label={control.label} checked={value === "true"}
          onchange={e => commitToggle(e.currentTarget, () => value === "true",
            checked => send({ set: { json: String(checked) } }))} />
        启用
      </label>
    {:else}
      {#each control.editor.json.presets as preset (preset.json)}
        <button class="btn" aria-pressed={preset.json === value} onclick={() => send({ set: { json: preset.json } })}>{preset.label}</button>
      {/each}
      <code>{value}</code>
      <button class="btn" onclick={edit}>编辑 JSON</button>
    {/if}
    {#if owned}
      <button class="btn" onclick={() => send("reset")}>{local ? "恢复继承" : "恢复插件默认"}</button>
    {:else if local}
      <button class="btn" onclick={() => send("localize")}>复制到本厂</button>
    {:else}
      <button class="btn" onclick={() => send({ set: { json: value } })}>固定为项目值</button>
    {/if}
  {/if}
  {#if error}<p role="alert">{error}</p>{/if}
</fieldset>

<style>
  fieldset { display: flex; flex-wrap: wrap; align-items: center; gap: 6px; border: 0; min-width: 0; margin: 10px 0 0; padding: 0; font-size: 12px; }
  legend { padding: 0 0 5px; font-weight: 600; }
  span { color: var(--muted); font-size: 11px; margin-right: auto; }
  .owned { color: var(--accent); }
  label { display: flex; align-items: center; gap: 4px; cursor: pointer; }
  .btn { padding: 5px 7px; font-size: 11.5px; }
  .btn[aria-pressed="true"] { border-color: var(--accent); color: var(--accent); }
  legend, code, p, .btn { overflow-wrap: anywhere; max-width: 100%; }
  textarea, code, p { width: 100%; min-width: 0; margin: 0; }
  code { white-space: pre-wrap; max-height: 7em; overflow: auto; }
  textarea { font-family: var(--mono); resize: vertical; background: var(--input-bg); padding: 6px; border: 1px solid var(--line-strong); border-radius: var(--radius-sm); }
  p { color: var(--danger); }
</style>
