<script lang="ts">
  import type { GameQuery, ReportIcon } from "$lib/runtime/game-bindings";
  import { downloadFile } from "$lib/ui/download";

  // Keep the exact receipt opaque. Re-parsing a solver result on the UI
  // thread costs memory and can silently round native document identifiers.
  let { reply, filename }: { reply: GameQuery; filename: string } = $props();
  const view = $derived(reply.view);
  const summary = $derived(view && (view.facts.length || view.notes.length || view.tables.length));
  let raw = $state(false);
  let feedback = $state("");
  const previewLimit = 80_000;
  // Never leave half a surrogate pair at the edge of a clipped preview.
  const preview = $derived(reply.raw.slice(0,
    (reply.raw.codePointAt(previewLimit - 1) ?? 0) > 0xffff ? previewLimit - 1 : previewLimit));

  // The SDK supplies bounded straight-alpha RGBA, never a URL or markup.
  function paint(canvas: HTMLCanvasElement, icon: ReportIcon) {
    function draw({ width, height, pixels }: ReportIcon) {
      const context = canvas.getContext("2d");
      if (!context) return;
      canvas.width = width;
      canvas.height = height;
      const frame = context.createImageData(width, height);
      const bytes = atob(pixels);
      for (let i = 0; i < bytes.length; i++) frame.data[i] = bytes.charCodeAt(i);
      context.putImageData(frame, 0, 0);
    }
    draw(icon);
    return { update: draw };
  }

  async function copy() {
    try {
      await navigator.clipboard.writeText(reply.raw);
      feedback = "已复制完整 JSON";
    } catch {
      feedback = "无法写入剪贴板，请下载完整 JSON。";
    }
  }
</script>

<div class="actions">
  {#if summary}
    <button class="btn" class:on={!raw} aria-pressed={!raw} onclick={() => raw = false}>概览</button>
    <button class="btn" class:on={raw} aria-pressed={raw} onclick={() => raw = true}>原始 JSON</button>
  {/if}
  <button class="btn copy" onclick={copy}>复制全文</button>
  <button class="btn" onclick={() => downloadFile(reply.raw, filename)}>下载完整 JSON</button>
</div>
{#if feedback}<p role="status">{feedback}</p>{/if}

{#if view && summary && !raw}
  <section aria-label="结果概览">
    {#if view.facts.length}
      <dl>
        {#each view.facts as fact}
          <div><dt>{fact.label}</dt><dd>{fact.value}</dd></div>
        {/each}
      </dl>
    {/if}
    {#if view.notes.length}
      <ul>{#each view.notes as note}<li>{note}</li>{/each}</ul>
    {/if}
    {#each view.tables as table}
      <div>
        <div class="title">
          <h4>{table.title}</h4>
          <span>{table.rows.length < table.total ? "显示 " + table.rows.length + " / " : "共 "}{table.total} 行</span>
        </div>
        <div class="scroll">
          <table aria-label={table.title}>
            <thead><tr>{#each table.columns as label}<th scope="col">{label}</th>{/each}</tr></thead>
            <tbody>
              {#each table.rows as row}
                <tr>
                  {#each row.cells as cell, i}
                    <td>{#if i === 0 && row.icon}<canvas aria-hidden="true" use:paint={row.icon}></canvas>{/if}{cell}</td>
                  {/each}
                </tr>
              {/each}
            </tbody>
          </table>
        </div>
      </div>
    {/each}
  </section>
{:else}
  {#if reply.raw.length > previewLimit}<p>这里只显示开头部分，复制或下载可获取完整结果。</p>{/if}
  <textarea aria-label="原始运行结果" spellcheck="false" readonly value={preview}></textarea>
{/if}

<style>
  .actions, .title { display: flex; flex-wrap: wrap; align-items: center; gap: 6px; }
  .copy { margin-inline-start: auto; }
  h4, dl, dd, p, ul { margin: 0; }
  section { display: grid; grid-template-columns: minmax(0, 1fr); gap: 16px;
    grid-auto-rows: min-content; overflow-y: auto;
    font-size: 13px; line-height: 1.5; font-variant-numeric: tabular-nums; }
  p, dt, .title span { color: var(--muted); font-size: 13px; }
  dl { display: grid; grid-template-columns: repeat(auto-fit, minmax(min(145px, 100%), 1fr));
    gap: 12px; padding: 12px; background: var(--panel); border: 1px solid var(--line); border-radius: var(--radius); }
  dd { font-weight: 600; font-size: 16px; }
  ul { padding-inline-start: 20px; }
  li + li { margin-top: 6px; }
  .title { justify-content: space-between; margin-bottom: 6px; }
  .scroll { overflow-x: auto; border: 1px solid var(--line); border-radius: var(--radius); }
  table { border-collapse: collapse; width: 100%; }
  dt, dd, h4, th, td, li { white-space: pre-wrap; }
  th, td { min-width: 72px; max-width: 240px; text-align: start; padding: 7px 10px; vertical-align: top; }
  th { color: var(--muted); font-weight: 500; background: var(--panel); }
  td { border-top: 1px solid var(--line); }
  canvas { max-width: 26px; max-height: 26px; margin-inline-end: 6px; vertical-align: middle; }
  tbody tr:hover { background: var(--card-hover); }
  textarea { width: 100%; box-sizing: border-box; flex: 1; resize: none; min-height: 230px;
    font: 12px/1.55 var(--mono); color: var(--text); background: var(--input-bg);
    padding: 10px; border: 1px solid var(--line); border-radius: var(--radius); }
  @media (max-width: 740px) {
    section { overflow-y: visible; }
  }
</style>
