<script lang="ts">
  import { onDestroy, untrack } from "svelte";
  import { analyzeExchange, cancelAnalysis, parseExchangePorts } from "../../runtime/client";
  import { runtime } from "../../runtime/store.svelte";
  import type {
    ActivityBound_Serialize as Bound, ActivityReport_Serialize as Report,
    ExchangePort_Serialize as Port, FactoryExchangeOutput_Serialize as Output,
  } from "../../runtime/bindings";
  import { decodeExtension } from "../input";
  import ExchangeBreakdown from "./ExchangeBreakdown.svelte";

  let { source, rowUnits, bound, allowApproximate, disabled }: {
    source: { loader: string; json: string; preview: Extract<Report, { status: "preview" }> };
    rowUnits: ReadonlyMap<string, string>;
    bound: (b: Bound) => string;
    allowApproximate: boolean;
    disabled: boolean;
  } = $props();

  // A solve version is stable across unrelated edits, but changes on undo
  // even if the factory bytes return to their old value. A game can be
  // reinstalled under the same context ID without a document edit.
  const project = $derived(runtime.selectedProjectId);
  const target = $derived(runtime.selectedTarget);
  const factory = $derived(runtime.selectedFactory);
  const context = $derived(runtime.effectiveContextId);
  const game = $derived.by(() => {
    void runtime.prototypeKey;
    void runtime.publicationVersion;
    return project == null ? null : runtime.captureEdit(project).context_generation;
  });
  const version = $derived(project != null && target?.factory != null
    ? runtime.analysisVersion({ project, factory: target.factory }) : null);
  const owner = $derived(project != null && target?.factory != null && version
    ? { project, factory: target.factory, context, game, version } : null);
  const blocked = $derived(!context ? "请先载入当前项目的游戏数据。"
    : !factory?.strict_source ? "请在工厂启用严格供给，明确原料与电力来源。"
    : source.preview.model.fidelity === "unsupported" ? "此模型不支持联合求解。"
    : source.preview.model.fidelity === "approximate" && !allowApproximate
      ? "请先在模型说明中确认接受近似假设。" : "");

  let expanded = $state(false);
  let picker = $state<HTMLInputElement>();
  let filename = $state("");
  let ports = $state.raw<Port[]>([]);
  let output = $state.raw<Output>();
  let error = $state("");
  let notice = $state("");
  let runId = $state("");
  let reading = $state(false);
  let serial = 0;
  const pending = $derived(reading || !!runId);

  function stop() {
    // A file read or IPC reply may finish after cancellation.
    ++serial;
    const id = runId;
    runId = "";
    reading = false;
    if (id) void cancelAnalysis(id).catch(() => {});
  }

  function cancel() {
    stop();
    notice = "已取消本次联合试算";
  }

  let previous = untrack(() => owner);
  let permitted = untrack(() => allowApproximate);
  $effect.pre(() => {
    const current = owner;
    const consent = allowApproximate;
    untrack(() => {
      if (previous !== current) {
        if (pending || ports.length) notice = "工厂或游戏数据已变化，请重新选择并核对交换端口。";
        stop();
        output = undefined;
        ports = [];
        filename = error = "";
      } else if (permitted && !consent && (output || runId)) {
        stop();
        output = undefined;
        notice = error = "";
      }
      previous = current;
      permitted = consent;
    });
  });
  onDestroy(stop);

  async function readFile(picker: HTMLInputElement) {
    const file = picker.files?.[0];
    picker.value = "";
    const selected = owner;
    if (!file || !selected || disabled) return;
    stop();
    const ticket = serial;
    filename = file.name;
    error = notice = "";
    output = undefined;
    ports = [];
    reading = true;
    try {
      const bytes = await file.arrayBuffer();
      if (ticket !== serial || selected !== owner) return;
      const decoded = await parseExchangePorts(decodeExtension(bytes));
      if (ticket === serial && selected === owner) ports = decoded;
    } catch (e) {
      if (ticket === serial && selected === owner) error = e instanceof Error ? e.message : String(e);
    } finally {
      if (ticket === serial) reading = false;
    }
  }

  async function run() {
    const selected = owner;
    if (!selected || disabled || pending || blocked || !ports.length) return;
    const expected = runtime.captureEdit(selected.project);
    const id = runId = crypto.randomUUID();
    error = notice = "";
    output = undefined;
    try {
      const result = await analyzeExchange(id, selected.project, selected.factory, {
        loader: source.loader, json: source.json, ports,
        expected_revision: source.preview.revision, allow_approximate: allowApproximate,
      }, expected);
      if (id !== runId || selected !== owner || blocked) return;
      const { report } = result;
      if (result.revision !== source.preview.revision || result.loader !== source.loader ||
          result.context_id !== selected.context || report.project !== selected.project ||
          report.factory !== selected.factory || report.revision < selected.version.since) {
        throw new Error("联合试算与当前工厂、游戏数据或模型预览不匹配，请重试。");
      }
      output = result;
    } catch (e) {
      if (id === runId && selected === owner) error = e instanceof Error ? e.message : String(e);
    } finally {
      if (id === runId) runId = "";
    }
  }
</script>

{#if owner && factory}
  <details bind:open={expanded} ontoggle={e => { if (!e.currentTarget.open && pending) cancel(); }}>
    <summary>工厂联合试算 · {factory.name}</summary>
    {#if expanded}
      <p>按当前工厂的目标、已启用机制、外供价格、预算和求解器一起求最小成本。只读试算，不修改工厂或蓝图。</p>
      <p>选择 UTF-8 JSON 端口文件，关联零平衡行与指定品质的物品（item/s）或电力（W）。请先核对方向和单位。</p>
      <div class="controls">
        <input hidden type="file" accept=".json,application/json" aria-label="交换端口文件"
          bind:this={picker} disabled={disabled || pending} onchange={e => readFile(e.currentTarget)} />
        <button class="btn" disabled={disabled || pending} onclick={() => picker?.click()}>选择端口文件…</button>
        <span>{filename}</span>
        {#if pending}
          <span role="status">{reading ? "正在读取端口" : "正在联合试算"}…</span>
          <button class="btn" onclick={cancel}>{reading ? "取消读取" : "取消联合试算"}</button>
        {:else}
          <button class="btn primary" disabled={disabled || !ports.length || !!blocked} onclick={run}>
            {output ? "重新联合试算" : "开始联合试算"}
          </button>
        {/if}
      </div>
      {#if blocked}<p class="warn">{blocked}</p>{/if}
      {#if error}<p class="error" role="alert">{error}</p>
      {:else if notice}<p role="status">{notice}</p>{/if}
      {#if ports.length}
        {#key output}
          <ExchangeBreakdown {ports} {output} {rowUnits} {bound} rows={source.preview.rows} />
        {/key}
      {/if}
    {/if}
  </details>
{/if}

<style>
  details { margin: 12px 0; padding: 10px 12px; border: 1px solid var(--line); border-radius: 6px; }
  summary { cursor: pointer; font-weight: 600; }
  p { color: var(--muted); font-size: 12px; margin: 6px 0; line-height: 1.5; }
  .controls { display: flex; flex-wrap: wrap; align-items: center; gap: 8px 12px; margin: 10px 0; }
  .controls span { min-width: 0; font-size: 12px; color: var(--muted); }
  .warn { color: var(--warn); }
  .error { color: var(--danger); white-space: pre-wrap; }
</style>
