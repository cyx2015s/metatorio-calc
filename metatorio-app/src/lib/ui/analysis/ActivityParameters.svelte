<script module lang="ts">
  import type { ActivityChange, ActivityField } from "../../runtime/bindings";

  // The owner keeps the draft even while another file's repair form is open.
  // Send strings unchanged so Rust can validate the exact numeric literals.
  export class ParameterDraft {
    readonly fields: ActivityField[];
    values: string[] = $state([]);

    constructor(fields: ActivityField[]) {
      this.fields = fields;
      this.values = fields.map(f => f.value);
    }

    get changes(): ActivityChange[] {
      return this.fields.flatMap((f, i) => f.value === this.values[i] ? [] : [{ id: f.id, value: this.values[i] }]);
    }
  }
</script>

<script lang="ts">
  let { draft, disabled, apply, close, repair = false }: {
    draft: ParameterDraft;
    disabled: boolean;
    apply: (changes: ActivityChange[]) => void;
    close: () => void;
    repair?: boolean;
  } = $props();
  const changes = $derived(draft.changes);
</script>

<section aria-label={repair ? "候选文件参数" : "模型参数"}>
  <h3>{repair ? "修复候选文件" : "调整参数"}</h3>
  {#if repair}
    <p>预览通过后才能打开。修复后的副本将作为撤销起点，原文可单独下载。</p>
  {:else}
    <p>修改在副本中一起生效。可撤销最近 20 次修改，关闭或切换文件前请下载需要保留的副本。</p>
  {/if}
  <form onsubmit={e => { e.preventDefault(); if (!disabled && changes.length) apply(changes); }}>
    <div class="fields">
      {#each draft.fields as field, i (field.id)}
        <label>
          <span>{field.label}</span>
          {#if field.kind.number}
            <input type="text" inputmode="decimal" bind:value={draft.values[i]} {disabled}
              aria-label={field.label} data-parameter={field.id} required />
            <span class="unit">{field.kind.number.unit}</span>
          {:else if field.kind.choice}
            <select bind:value={draft.values[i]} {disabled} aria-label={field.label} data-parameter={field.id}>
              {#if !field.kind.choice.options.some(option => option.value === field.value)}
                <option disabled value={field.value}>已不可用，请重选 · 旧值 {JSON.stringify(field.value)}</option>
              {/if}
              {#each field.kind.choice.options as option (option.value)}
                <option value={option.value}>{option.label}</option>
              {/each}
            </select>
          {/if}
        </label>
      {/each}
    </div>
    <button type="submit" class="btn primary" disabled={disabled || !changes.length}>应用并预览</button>
    <button type="button" class="btn" {disabled} onclick={close}>{repair ? "取消修复" : "放弃修改"}</button>
  </form>
</section>

<style>
  h3 { margin: 16px 0 6px; font-size: 16px; }
  p, .unit { color: var(--muted); font-size: 12px; }
  p { margin: 0; }
  .fields { display: grid; grid-template-columns: repeat(auto-fit, minmax(min(100%, 260px), 1fr));
    gap: 14px 20px; margin: 18px 0; }
  label { display: grid; grid-template-columns: minmax(0,1fr) auto; align-items: center; gap: 6px 10px; }
  label > span:first-child, select { grid-column: 1 / -1; }
  input, select { min-width: 0; width: 100%; height: 32px; box-sizing: border-box; padding: 5px 8px;
    background: var(--input-bg); border: 1px solid var(--line-strong); border-radius: 5px; }
  .unit { max-width: 100px; }
  button + button { margin-left: 6px; }
</style>
