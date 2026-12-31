<script lang="ts">
  import QuickMenu from "./QuickMenu.svelte";
  import FlowRef from "./FlowRef.svelte";
  import { presentFlow } from "$lib/dual-var";
  // 统一流展示 chip：机制卡/求解结果共用。
  // 图标用正常大小的 HoverIcon（悬停详情 + 品质角标），数量带 +- 号，
  // 能量流用功率文本（W/kW/MW）。
  import { runtime } from "$lib/runtime/store.svelte.ts";
  import { rateMagnitude } from "$lib/flow-rate";
  import { dimensionLabel } from "$lib/resource-id";
  import { locationLabel } from "$lib/mechanics/located";
  import { resourceOf } from "$lib/flow-key";
  import type { DualVar, Location, DimensionValue } from "$lib/runtime/types";
  import { factorioSelectable } from "$lib/runtime/games.svelte";
  import { flowTraceActions, type FlowTraceHandler } from "$lib/mechanics/workspace";
  import { dismissHover } from "./hover-controller";

  let {
    flow,
    amount,
    scale = 1,
    size = 22,
    showName = false,
    solved = false,
    location, dimensions,
    onTraceFlow,
  }: {
    flow: DualVar;
    /** 每秒流量（正 = 产出，负 = 消耗）。 */
    amount: number;
    /** 求解用量缩放（无求解结果时为 1）。 */
    scale?: number;
    /** 图标边长。 */
    size?: number;
    showName?: boolean;
    solved?: boolean;
    location?: Location;
    dimensions?: DimensionValue[];
    onTraceFlow?: FlowTraceHandler;
  } = $props();

  const timeScale = $derived(runtime.selectedProject?.settings.time_scale ?? "seconds");
  const info = $derived(presentFlow(flow, (kind, name) => runtime.localizedName(kind, name)));
  const actual = $derived(amount * scale);
  const isZero = $derived(actual === 0);
  const formattedQty = $derived(!Number.isFinite(actual) ? "—" : isZero ? "0" :
    (actual < 0 ? "-" : "+") + rateMagnitude(flow, actual, timeScale));
  const chipLabel = $derived([
    location && locationLabel(location, (k,n) => runtime.localizedName(k,n)),
    dimensionLabel(dimensions),
    `${info.description} ${isZero ? "零流量" : amount > 0 ? "产出" : "消耗"} ${formattedQty}`,
  ].filter(Boolean).join(" · "));

  const canSuggest = $derived(factorioSelectable("recommend"));
  function handleContextMenu(event: MouseEvent) {
    if (!onTraceFlow || !canSuggest) return;
    event.preventDefault();
    dismissHover();
    onTraceFlow(resourceOf({flow, location, dimensions}), "suggest");
  }

</script>

{#if onTraceFlow}
  <QuickMenu label={`${info.label} 快捷操作`} actions={() => flowTraceActions(onTraceFlow, resourceOf({flow, location, dimensions}), canSuggest)}>
    {#snippet trigger(toggle, open)}
      <button
        type="button"
        class="flow-chip interactive"
        class:out={amount > 0 && !isZero}
        class:zero={isZero}
        class:menu-open={open}
        aria-label={chipLabel}
        aria-haspopup="menu"
        aria-expanded={open}
        onclick={toggle}
        oncontextmenu={handleContextMenu}
      >
        <FlowRef {flow} {dimensions} {size} {showName} showQualifiers={showName} nested flowRate={amount * scale} rateBasis={solved ? "solution" : "unit"} hint={canSuggest ? "左键打开快捷操作 · 右键查看建议" : "左键打开快捷操作"} />
        <span class="mono">{formattedQty}</span>
      </button>
    {/snippet}
  </QuickMenu>
{:else}
  <span
    class="flow-chip"
    class:out={amount > 0 && !isZero}
    class:zero={isZero}
    aria-label={chipLabel}
  >
    <FlowRef {flow} {dimensions} {size} {showName} showQualifiers={showName} flowRate={amount * scale} rateBasis={solved ? "solution" : "unit"} />
    <span class="mono">{formattedQty}</span>
  </span>
{/if}

<style>
  .flow-chip {
    display: inline-flex;
    align-items: center;
    gap: 5px;
    min-height: 26px;
    padding: 1px 8px 1px 3px;
    color: var(--text);
    background: var(--input-bg);
    border: 1px solid var(--line-strong);
    border-radius: var(--radius-sm);
    font: inherit;
    font-size: 12px;
    white-space: nowrap;
    transition: border-color var(--transition-fast, 120ms cubic-bezier(0.22, 1, 0.36, 1)),
      background-color var(--transition-fast, 120ms cubic-bezier(0.22, 1, 0.36, 1));
  }

  .flow-chip.interactive {
    cursor: pointer;
  }

  .flow-chip:hover,
  .flow-chip.menu-open {
    border-color: var(--muted);
    background: var(--card-hover);
  }

  .flow-chip.out {
    border-color: var(--ok-line);
    background: color-mix(in srgb, var(--ok-dim) 70%, var(--input-bg));
  }

  .flow-chip.out:hover,
  .flow-chip.out.menu-open {
    border-color: var(--ok);
  }

  .flow-chip.zero {
    opacity: 0.72;
  }

  .flow-chip .mono {
    color: var(--text);
    font-family: var(--mono);
    font-variant-numeric: tabular-nums;
    font-size: 12px;
    font-weight: 600;
    letter-spacing: -0.01em;
  }

  .flow-chip.out .mono {
    color: var(--ok);
  }

  .flow-chip.zero .mono {
    color: var(--muted);
  }
</style>
