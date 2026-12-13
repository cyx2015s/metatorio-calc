<script lang="ts">
  import type { BlueprintExportResult, BlueprintPortFlow, BlueprintResourceRef } from "$lib/runtime/types";
  import HoverIcon from "./HoverIcon.svelte";

  let {
    result, resourceLabel, portRateText,
  }: {
    result: BlueprintExportResult;
    resourceLabel: (res: BlueprintResourceRef) => string;
    portRateText: (flow: BlueprintPortFlow) => string;
  } = $props();

  let selected = $state(0);
  const box = $derived(result.bounding_box);
  const lines = $derived(result.production_lines);
  const active = $derived(lines[selected]);
  const divided = $derived(lines.length > 1);
  const title = $derived(result.dense ? "紧排接驳图" : divided ? "分区接驳图" : "总线接驳图");
  let highlighted = $state(-1);

  function selectLine(index: number) {
    selected = index;
    highlighted = -1;
  }

  const targets = $derived(lines.map((line) =>
    [...new Set(line.connections.filter((port) => port.output)
      .map((port) => resourceLabel(port.flow.resource)))].join("、")
  ));

  // The exported bounds include labels and optional sandbox equipment.
  // Use tile centers for ports and tile edges for production rectangles.
  function left(x: number) {
    return (100 * (x - box.min_x)) / box.width + "%";
  }

  function top(y: number) {
    return (100 * (y - box.min_y)) / box.height + "%";
  }
</script>

<div class="lines">
  <div class="map-wrap">
    <strong>{title}</strong>
    {#if result.dense}
      <span class="muted">
        {active.connections.filter((p) => !p.output).length} 入 · {active.connections.filter((p) => p.output).length} 出
        · 已达到当前带速和堆叠层数下的最少带数
      </span>
    {/if}
    <div
      class="map"
      role="group"
      aria-label={title}
      style:aspect-ratio={box.width / box.height}
    >
      {#each divided ? lines : [] as line, i}
        <button
          type="button"
          aria-pressed={i === selected}
          aria-label={(i + 1) + " 区 " + targets[i]}
          title={targets[i]}
          style:left={left(line.bounds.min_x)}
          style:top={top(line.bounds.min_y)}
          style:width={100 * line.bounds.width / box.width + "%"}
          style:height={100 * line.bounds.height / box.height + "%"}
          onclick={() => selectLine(i)}
        >{i + 1}</button>
      {/each}
      {#each active.connections as port, i}
        <span
          class="pin"
          class:highlighted={i === highlighted}
          class:output={port.output}
          style:left={left(port.x + 0.5)}
          style:top={top(port.y + 0.5)}
        ></span>
      {/each}
    </div>
    <span class="muted">
      {divided ? "选择生产区后，" : ""}点选坐标定位端口。蓝图左上角为 (0, 0)，向右为 X，向下为 Y。
    </span>
    {#if result.effective_options.include_port_labels}
      <span class="muted">组合器标注每分钟净流量，取整后非零至少为 1，按需溢流为 0。</span>
    {/if}
  </div>

  <div class="detail">
    <div class="heading" aria-live="polite">
      <strong>{divided ? (selected + 1) + " 区 · " + targets[selected] : "各端口流量"}</strong>
      <span class="muted">{active.machines} 台机器</span>
    </div>
    {#each active.connections as { x, y, output, flow }, i}
      <div class="port" role="group" class:located={i === highlighted} onpointerenter={() => (highlighted = i)}>
        <span class:output>{output ? "输出" : "输入"}</span>
        <HoverIcon type={flow.resource.kind} name={flow.resource.name} detailKind={flow.resource.kind}
          quality={flow.resource.quality ?? undefined} size={16} />
        <span>
          {resourceLabel(flow.resource)}
          {#if flow.temperature}
            {@const [lo, hi] = flow.temperature}
            <span class="muted">{lo === hi ? lo : lo + "–" + hi} °C</span>
          {/if}
        </span>
        <span class="mono">{portRateText(flow)}</span>
        <button
          type="button" class="mono coordinate"
          title={"定位" + resourceLabel(flow.resource) + (output ? "出口" : "入口")}
          aria-pressed={i === highlighted}
          onfocus={() => (highlighted = i)}
          onclick={() => (highlighted = i)}
        >({x - box.min_x}, {y - box.min_y})</button>
      </div>
    {/each}
  </div>
</div>

<style>
  .lines {
    display: grid;
    grid-template-columns: minmax(0, 2fr) minmax(0, 3fr);
    gap: 14px;
    padding: 10px;
    border: 1px solid var(--line);
    border-radius: var(--radius-sm);
    font-size: 11px;
    overflow-wrap: anywhere;
  }

  .map-wrap, .detail {
    display: grid;
    align-content: start;
    gap: 6px;
  }

  .detail {
    max-height: 330px;
    overflow-y: auto;
    padding-inline: 2px 6px;
  }

  .map {
    position: relative;
    width: 100%;
    min-height: 96px;
    max-height: 240px;
    background: var(--input-bg);
  }

  .map button {
    position: absolute;
    padding: 0;
    min-width: 0;
    min-height: 0;
    overflow: hidden;
    border-radius: 3px;
    background: var(--panel-elev);
    border: 1px solid var(--line-strong);
    color: var(--muted);
    font-weight: 600;
    cursor: pointer;
  }

  .map button:hover, .map button[aria-pressed="true"] {
    background: var(--accent-dim);
    border-color: var(--accent);
    color: var(--text);
  }

  .pin {
    position: absolute;
    width: 5px;
    height: 5px;
    border-radius: 50%;
    background: currentColor;
    pointer-events: none;
    transform: translate(-50%, -50%);
  }

  .pin, .port > span:first-child { color: var(--accent); }
  .pin.output, .port > span.output { color: var(--ok); }
  .heading { display: flex; flex-wrap: wrap; gap: 4px 10px; }

  .port {
    display: grid;
    grid-template-columns: auto 16px minmax(0, 1fr) auto minmax(9ch, max-content);
    gap: 6px;
    align-items: center;
  }

  .pin.highlighted {
    z-index: 1;
    width: 10px;
    height: 10px;
    box-shadow: 0 0 0 2px var(--input-bg), 0 0 0 3px currentColor;
  }

  .located { background: var(--accent-dim); }
  .coordinate {
    padding: 3px 0;
    color: var(--muted);
    text-align: right;
    background: none;
    border: 0;
    font-size: inherit;
    white-space: nowrap;
    cursor: pointer;
  }
  .located .coordinate { color: var(--text); }
  .coordinate:focus-visible { outline: 1px solid var(--accent); }

  @media (max-width: 640px) {
    .lines { grid-template-columns: minmax(0, 1fr); }
  }
</style>
