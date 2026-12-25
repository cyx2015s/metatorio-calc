<script lang="ts">
  import { runtime } from "$lib/runtime/store.svelte";
  import type { BlueprintExportResult } from "$lib/runtime/types";
  import { beaconFocus, constructionFields, drawFactory, percent, receiverCenter, receiverFocus, tileAt, type BeaconFocus, type MapFocus, type Viewport } from "./blueprint-map";

  let { data, focused = $bindable(null) }: {
    data: BlueprintExportResult;
    focused: MapFocus | null;
  } = $props();

  let canvas: HTMLCanvasElement;
  let width = $state(0);
  let height = $state(0);
  let camera = $state<{ x: number; y: number; scale: number } | null>(null);
  let drag: { id: number; x: number; y: number; view: Viewport } | null = null;
  let hover = $state("");
  let showConstruction = $state(false);
  const fields = $derived(showConstruction ? constructionFields(data) : []);
  let coverage = $state.raw<BeaconFocus | null>(null);
  let hoveredTile: number[] | null = null;
  function leave() {
    hoveredTile = null;
    hover = "";
    coverage = null;
  }
  const receiver = $derived(focused && "center" in focused ? focused : null);
  const port = $derived(focused && "flow" in focused ? focused : null);
  const center = $derived(receiverCenter(receiver));
  const pinned = $derived(center ? receiverFocus(data.glyphs, center) : null);
  const bounds = $derived.by(() => {
    const box = data.production_bounds;
    if (!fields.length) return box;
    let { min_x, min_y, max_x, max_y } = box;
    for (const r of fields) {
      min_x = Math.min(min_x, r.x);
      min_y = Math.min(min_y, r.y);
      max_x = Math.max(max_x, r.x + r.w - 1);
      max_y = Math.max(max_y, r.y + r.h - 1);
    }
    return { min_x, min_y, max_x, max_y, width: max_x - min_x + 1, height: max_y - min_y + 1 };
  });
  const fit = $derived(Math.max(0.001, Math.min(
    (width - 48) / bounds.width, (height - 48) / bounds.height,
  )));
  const view = $derived<Viewport>({
    width, height, scale: Math.max(fit, camera?.scale ?? fit),
    cx: camera?.x ?? bounds.min_x + bounds.width / 2,
    cy: camera?.y ?? bounds.min_y + bounds.height / 2,
  });

  // Only a new selection should move the viewport. Resizing or dragging must
  // not immediately snap the camera back onto a previously selected port.
  $effect(() => {
    if (center) camera = { x: center[0], y: center[1], scale: 26 };
    else if (port) camera = { x: port.x + 0.5, y: port.y + 0.5, scale: 26 };
    else camera = null;
    leave();
  });
  $effect(() => {
    if (width && height) drawFactory(canvas, data, view, port, coverage ?? pinned, fields);
  });

  function move(x: number, y: number, scale: number) {
    camera = {
      x: Math.min(bounds.max_x + 1, Math.max(bounds.min_x, x)),
      y: Math.min(bounds.max_y + 1, Math.max(bounds.min_y, y)),
      scale,
    };
    leave();
  }

  function reset() {
    camera = null;
    focused = null;
    leave();
  }

  function zoom(by: number, x = width / 2, y = height / 2) {
    const at = tileAt(view, x, y);
    const scale = Math.min(Math.max(fit * 3, 72), view.scale * by);
    if (scale <= fit) return reset();
    move(at.x - (x-width/2)/scale, at.y - (y-height/2)/scale, scale);
  }

  function key(event: KeyboardEvent) {
    switch (event.key) {
      case "+":
      case "=": zoom(1.45); break;
      case "-": zoom(1/1.45); break;
      case "0": reset(); break;
      case "ArrowLeft": move(view.cx - 50/view.scale, view.cy, view.scale); break;
      case "ArrowRight": move(view.cx + 50/view.scale, view.cy, view.scale); break;
      case "ArrowUp": move(view.cx, view.cy - 50/view.scale, view.scale); break;
      case "ArrowDown": move(view.cx, view.cy + 50/view.scale, view.scale); break;
      default: return;
    }
    event.preventDefault();
    event.stopPropagation();
  }

  function movePointer(event: PointerEvent) {
    if (drag) {
      if (event.pointerId === drag.id) {
        const { x, y, view: start } = drag;
        move(start.cx + (x - event.clientX)/start.scale, start.cy + (y - event.clientY)/start.scale, start.scale);
      }
      return;
    }
    const p = tileAt(view, event.offsetX, event.offsetY);
    for (const g of data.glyphs) {
      const tile = g.tiles.find(([x,y]) => p.x >= x && p.x < x + g.width && p.y >= y && p.y < y + g.height);
      if (!tile) continue;
      if (tile === hoveredTile) return;
      hoveredTile = tile;
      coverage = data.total_beacons ? beaconFocus(data.glyphs, g, tile) : null;
      const name = runtime.localizedName("entity", g.name);
      const recipe = g.recipe ? " · " + runtime.localizedName("recipe", g.recipe) : "";
      const quality = g.quality ? " · " + runtime.localizedName("quality", g.quality) : "";
      hover = name + quality + recipe + "　" + g.width + " × " + g.height;
      if (g.kind === "storage") {
        const box = data.output_chests?.find(d => d.x === tile[0] && d.y === tile[1]);
        if (box) {
          const item = box.flow.resource;
          hover += " · " + runtime.localizedName("item", item.name);
          if (item.quality) hover += " · " + runtime.localizedName("quality", item.quality);
        }
      }
      if (g.kind === "roboport" && data.effective_options.roboport) {
        hover += " · 建筑半径 " + data.effective_options.roboport.construction_radius + " 格";
      }
      if (coverage) {
        const count = coverage.targets.length;
        hover += g.kind === "beacon" ? " · 覆盖 " + count + " 台机器" : " · 受到 " + count + " 座信标影响";
      }
      return;
    }
    leave();
  }

  // A non-passive listener keeps zooming inside the canvas on WebView2.
  function wheel(node: HTMLCanvasElement) {
    function onwheel(e: WheelEvent) {
      e.preventDefault();
      zoom(Math.exp(-0.002 * e.deltaY), e.offsetX, e.offsetY);
    }
    node.addEventListener("wheel", onwheel, { passive: false });
    return { destroy: () => node.removeEventListener("wheel", onwheel) };
  }
</script>

<div class="map">
  <div class="surface" bind:clientWidth={width} bind:clientHeight={height}>
    <canvas
      use:wheel
      bind:this={canvas}
      aria-label="生产区布局，方向键移动，加减号缩放，0 键复位"
      tabindex="0"
      onkeydown={key}
      onpointerdown={(e) => {
        if (e.button !== 0) return;
        canvas.focus({ preventScroll: true });
        canvas.setPointerCapture(e.pointerId);
        drag = { id: e.pointerId, x: e.clientX, y: e.clientY, view };
      }}
      onlostpointercapture={() => (drag = null)}
      onpointermove={movePointer}
      onpointerleave={leave}
      ondblclick={reset}
    ></canvas>
  </div>
  <div class="map-bar">
    <div class="hint">
      {#if hover}{hover}
      {:else if receiver}
        覆盖 {receiver.coverage} 座 · 相对产能 {percent(receiver.relative_capacity)} · 计划负载 {percent(receiver.utilization)}
      {:else}
        <span style="color:#56ccbc">■ 机器</span>
        {#if data.total_roboports}<span style="color:#9bec87">■ 机器人指令平台 × {data.total_roboports}</span>{/if}
        {#if data.total_beacons}<span style="color:#c997ef">■ 信标 · 悬停查看覆盖</span>{/if}
        <span style="color:#fa8a78">■ 机械臂</span>
        <span style="color:#dbde79">■ 电杆</span>
        <span style="color:#75dcff">▶ 输入</span>
        {#if data.output_chests?.length}<span style="color:#ffdc81">■ 成品箱 × {data.output_chests.length}</span>{/if}
        <span style="color:#ffc676">▶ 输出</span>
        <span class="gesture">拖动平移 · 滚轮缩放</span>
      {/if}
    </div>
    <div class="tools">
      {#if data.total_roboports}
        <button type="button" aria-pressed={showConstruction}
          onclick={() => { showConstruction = !showConstruction; reset(); }}>建筑范围</button>
      {/if}
      <button type="button" aria-label="缩小布局" onclick={() => zoom(1/1.45)}>−</button>
      <button type="button" aria-label="放大布局" onclick={() => zoom(1.45)}>＋</button>
      <button type="button" onclick={reset}>全景</button>
    </div>
  </div>
</div>

<style>
  .map { min-width: 0; min-height: 200px; display: flex; flex-direction: column; border-radius: 8px; overflow: hidden; background: #0f202b; }
  .surface { flex: 1; position: relative; min-height: 0; }
  canvas { display: block; position: absolute; inset: 0; width: 100%; height: 100%; cursor: grab; touch-action: none; }
  canvas:active { cursor: grabbing; }
  canvas:focus-visible { outline: 2px solid #75dcff; outline-offset: -2px; }
  .map-bar { display: flex; align-items: center; justify-content: space-between; gap: 8px; border-top: 1px solid #314655; padding: 6px 8px 6px 12px; background: #112632; color: #cedce5; container-type: inline-size; }
  .tools { border: 1px solid #416172; border-radius: 6px; display: flex; flex-shrink: 0; }
  .tools button { border: 0; border-radius: 4px; background: none; cursor: pointer; padding: 5px 9px; color: inherit; font-size: 12px; }
  .tools button:hover { background: #244253; }
  .tools button[aria-pressed="true"] { color: #b4f7a6; background: #234837; }
  .hint { min-width: 0; overflow: hidden; white-space: nowrap; text-overflow: ellipsis; font-size: 11px; line-height: 1.5; }
  .hint span { margin-right: 8px; }
  @container (max-width: 520px) {
    .hint .gesture { display: none; }
  }
  @container (max-width: 353px) {
    .hint span:nth-child(2), .hint span:nth-child(3) { display: none; }
  }
</style>
