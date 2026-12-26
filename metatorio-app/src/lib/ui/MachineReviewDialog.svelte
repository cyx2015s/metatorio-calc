<script module lang="ts">
  import type { AnalysisScope, ProjectId } from "$lib/runtime/bindings";
  export type ReviewOwner = { project: ProjectId; target: AnalysisScope; label: string };
</script>

<script lang="ts">
  import { untrack } from "svelte";
  import { SvelteSet } from "svelte/reactivity";
  import { diagnosticFrom } from "$lib/diagnostic";
  import { locationLabel } from "$lib/mechanics/located";
  import { machineReview, projectSavePath } from "$lib/runtime/client";
  import { runtime } from "$lib/runtime/store.svelte";

  let { owner, close, onReveal }: { owner: ReviewOwner; close: () => void; onReveal: (id: number) => void } = $props();

  // A dialog belongs to the exact selection at open, including A → B → A.
  // Sibling edits may advance the document revision without changing these inputs.
  const { project, target, label } = untrack(() => owner);
  const scope = target.universe != null
    ? { project, factory: target.universe, kind: "universe" as const }
    : { project, factory: target.factory };
  let path = $state<string | null>(null);
  const game = $derived.by(() => {
    void runtime.prototypeKey;
    return runtime.captureEdit(project).context_generation;
  });
  const inputs = $derived({
    project: runtime.selectedProjectId, target: runtime.selectedTarget,
    document: runtime.selectedScope, version: runtime.analysisVersion(scope), game,
  });
  const origin = untrack(() => inputs);
  const stale = $derived(origin !== inputs || origin.project !== project || origin.target !== target);
  let review = $state.raw<Awaited<ReturnType<typeof machineReview>> | null>(null);
  const chosen = new SvelteSet<number>();
  const pageSize = 50;
  let offset = $state(0);
  let error = $state("");
  let saving = $state<"checking" | "sent" | null>(null);
  let submitted = $state(0);
  let disposed = false;

  function show(node: HTMLDialogElement) {
    node.showModal();
    if (!stale) void inspect();
    return { destroy() {
      disposed = true;
      node.close();
    } };
  }

  async function inspect() {
    try {
      // Startup and external Save As can precede the UI's project-path cache.
      const [result, destination] = await Promise.all([machineReview(project, target), projectSavePath(project)]);
      if (disposed || stale) return;
      const { guard } = result;
      const previous = runtime.captureEdit(project);
      if (guard.revision > previous.revision || guard.context_generation !== previous.context_generation) {
        await runtime.refresh();
      }
      if (disposed || stale) return;
      const current = runtime.captureEdit(project);
      if (guard.project !== project || result.target.factory !== target.factory || result.target.universe !== target.universe
        || !guard.session || guard.session !== current.session || guard.context_generation !== current.context_generation
        || guard.revision > current.revision || guard.revision < (origin.version?.since ?? 0)) {
        throw Error("检查结果与当前工厂版本不符，请重新检查。");
      }
      path = destination;
      review = result;
    } catch (cause) {
      if (!disposed) error = diagnosticFrom(cause).message;
    }
  }

  async function confirm() {
    if (!review || stale || saving || !chosen.size || runtime.busy || runtime.autoPlanning) return;
    // Preserve document order and the guard returned with the preview.
    const mechanics = review.issues.filter(i => chosen.has(i.mechanic)).map(i => i.mechanic);
    saving = "checking";
    try {
      if (await projectSavePath(project) !== path || disposed || stale) {
        throw Error("工厂、保存路径或游戏数据已变化。请关闭后重新检查。");
      }
      saving = "sent";
      const result = await runtime.send({ scope: "disable-incompatible", action: { project, target, mechanics } }, review.guard);
      if (!result.changed) throw Error("未禁用任何机制，请重新检查。");
      submitted = mechanics.length;
    } catch (cause) {
      error = diagnosticFrom(cause).message;
    } finally {
      saving = null;
    }
  }
</script>

<dialog use:show aria-labelledby="review-title" oncancel={event => { event.preventDefault(); if (!saving) close(); }}>
  <header>
    <div>
      <h2 id="review-title">设备检查</h2>
      <p>{label}</p>
    </div>
    <button class="icon-btn" aria-label="关闭设备检查" disabled={!!saving} onclick={close}>×</button>
  </header>
  {#if saving}
    <p role="status">正在提交禁用操作…</p>
    {#if saving === "sent"}
      <footer><button class="btn" onclick={close}>关闭窗口，在后台继续</button></footer>
    {/if}
  {:else if submitted}
    <p role="status">已提交 {submitted} 条机制的禁用操作。请在生产结果中查看复算情况。可通过撤销恢复。</p>
  {:else if error || stale}
    <p role="alert">{error || "工厂、保存路径或游戏数据已变化。请关闭后重新检查。"}</p>
  {:else if !review}
    <p role="status">正在检查启用的设备…</p>
  {:else if !review.issues.length}
    <p role="status">当前已启用的设备中未发现已知兼容性冲突。</p>
  {:else}
    {@const issues = review.issues}
    <div class="toolbar">
      <label>
        <input type="checkbox" checked={chosen.size === issues.length}
          indeterminate={chosen.size > 0 && chosen.size < issues.length}
          onchange={e => e.currentTarget.checked ? issues.forEach(i => chosen.add(i.mechanic)) : chosen.clear()} />
        全选 {issues.length} 条冲突
      </label>
      {#if issues.length > pageSize}
        <button class="btn" disabled={!offset} onclick={() => (offset -= pageSize)}>上一页</button>
        <span>{offset + 1}–{Math.min(offset + pageSize, issues.length)}</span>
        <button class="btn" disabled={offset + pageSize >= issues.length} onclick={() => (offset += pageSize)}>下一页</button>
      {/if}
    </div>
    {#key offset}
      <ul aria-label="已启用的冲突设备">
        {#each issues.slice(offset, offset + pageSize) as issue (issue.mechanic)}
          <li data-diagnostic-code={issue.diagnostic.code}>
            <label>
              <input type="checkbox" checked={chosen.has(issue.mechanic)} aria-label={`选择机制 #${issue.mechanic}`}
                onchange={e => e.currentTarget.checked ? chosen.add(issue.mechanic) : chosen.delete(issue.mechanic)} />
              <span>
                <strong>#{issue.mechanic}
                  {#if issue.location} · {locationLabel(issue.location, (k, n) => runtime.localizedName(k, n))}{/if}
                </strong>
                {issue.diagnostic.message}
              </span>
            </label>
            <button class="btn" aria-label={`定位机制 #${issue.mechanic}`} onclick={() => {
              if (!stale) { close(); onReveal(issue.mechanic); }
            }}>定位</button>
          </li>
        {/each}
      </ul>
    {/key}
    <p class="warning">只禁用选中行，保留配置。提交后会复算，结果可能变化或仍无可行解。可一次撤销。
      {#if path}更改会自动保存到 {path}。如需保留原件，请先另存为。
      {:else}本项目尚未绑定文件。{/if}
    </p>
    <footer>
      <button class="btn" onclick={close}>取消</button>
      <button class="btn primary" disabled={!chosen.size || runtime.busy || runtime.autoPlanning}
        onclick={confirm}>确认禁用 {chosen.size} 条</button>
    </footer>
  {/if}
</dialog>

<style>
  dialog {
    width: min(600px, 94vw); max-height: 90dvh; margin: auto; padding: 18px;
    color: var(--text); background: var(--panel); border: 1px solid var(--line);
    border-radius: var(--radius); font-size: 13px; line-height: 1.5; overflow-wrap: anywhere;
  }
  dialog[open] { display: flex; flex-direction: column; gap: 14px; }
  dialog::backdrop { background: var(--backdrop); }
  header, footer, .toolbar, li, label { display: flex; align-items: center; gap: 10px; }
  header { justify-content: space-between; }
  h2, p, ul { margin: 0; }
  h2 { font-size: 16px; margin-bottom: 3px; }
  header p, .toolbar span { font-size: 12px; color: var(--muted); }
  .toolbar, footer { flex-wrap: wrap; justify-content: flex-end; }
  label { flex: 1; cursor: pointer; }
  .toolbar label { min-width: max-content; }
  ul { padding: 0; overflow-y: auto; min-height: 74px; }
  li { padding: 10px 4px; border-top: 1px solid var(--line); }
  li:hover { background: var(--card-hover); }
  li label { align-items: flex-start; }
  li input { margin-top: 4px; }
  strong { display: block; }
  .warning { font-size: 12px; background: var(--panel-elev); padding: 10px; border-radius: var(--radius-sm); }
  p[role=alert] { color: var(--danger); }
  @media (max-height: 520px) {
    dialog[open] { max-height: 96dvh; padding: 12px; gap: 8px; }
    .warning { padding: 6px; }
    li { padding: 6px 4px; }
  }
</style>
