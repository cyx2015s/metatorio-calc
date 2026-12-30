<script lang="ts">
  import { onDestroy } from "svelte";
  import type { ProcessIndex } from "../../mechanics/processes";
  import type { Localize } from "../../display-labels";
  import type { LinearIndicator_Serialize as Definition } from "../../runtime/bindings";
  import { parseLinearIndicator } from "../../runtime/client";
  import { decodeExtension } from "../input";
  import { termLabel } from "./analysis";

  let { definitions, name, processes, locked, loading = $bindable(false), universe, select, addBudget }: {
    definitions: Definition[];
    name: Localize;
    processes: ProcessIndex;
    locked: boolean;
    loading: boolean;
    universe: boolean;
    select: (m: Definition) => void;
    addBudget: (m: Definition) => void;
  } = $props();
  let fileInput: HTMLInputElement;
  let error = $state("");
  let selected = $state("");
  let disposed = false;
  onDestroy(() => {
    disposed = true;
    loading = false;
  });

  async function readFile() {
    const file = fileInput.files?.[0];
    fileInput.value = "";
    if (!file || loading || locked) return;
    error = "";
    loading = true;
    try {
      const bytes = await file.arrayBuffer();
      if (disposed || locked) return;
      const definition = await parseLinearIndicator(decodeExtension(bytes));
      if (disposed || locked) return;
      if (definition.terms.some(t => (t.location != null) !== universe)) {
        throw new Error(universe ? "宇宙工厂的每项指标都需要指定地点" : "普通工厂的指标不能指定地点");
      }
      const existing = definitions.find(m => m.id === definition.id);
      if (existing && JSON.stringify(existing) !== JSON.stringify(definition)) {
        throw new Error(`已有同名指标 ${definition.id}，请为不同定义使用不同的标识符`);
      }
      selected = definition.id;
      select(definition);
    } catch (e) {
      if (!disposed) error = e instanceof Error ? e.message : String(e);
    } finally {
      if (!disposed) loading = false;
    }
  }
</script>

<div class="indicators">
  <input hidden type="file" aria-label="线性指标文件" accept=".json,application/json" bind:this={fileInput} onchange={readFile} />
  <button class="btn" disabled={locked || loading} onclick={() => fileInput.click()}>{loading ? "正在读取…" : "导入线性指标"}</button>
  <span>读取 JSON 后可选作坐标轴。保存预算时，指标定义随工厂保存。</span>
  {#if error}<p role="alert">{error}</p>{/if}
  {#each definitions as m (m.id)}
    <details open={selected === m.id}>
      <summary>{m.label} · {m.unit} · {m.id} · {m.terms.length} 项</summary>
      {#each m.assumptions as note}<div>{note}</div>{/each}
      <textarea class="formula" readonly aria-label={m.label + " 计算项"} rows={Math.min(7, m.terms.length)}
        value={m.terms.map(t => termLabel(t, name, processes)).join("\n")}></textarea>
      <button class="btn" disabled={locked || loading} onclick={() => addBudget(m)}>用此指标添加预算</button>
    </details>
  {/each}
</div>

<style>
  .indicators { margin: 12px 0 6px; color: var(--muted); overflow-wrap: anywhere; line-height: 1.65; }
  span { margin-left: 6px; }
  summary { cursor: pointer; color: var(--accent); }
  details { margin-top: 6px; }
  .formula { display: block; width: 100%; box-sizing: border-box; resize: vertical; padding: 6px 10px; margin: 6px 0; color: var(--text); background: var(--input-bg); border: 1px solid var(--line); font: inherit; font-variant-numeric: tabular-nums; }
  p { color: var(--danger); margin: 4px 0; }
</style>
