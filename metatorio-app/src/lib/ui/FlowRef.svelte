<script lang="ts">
  import { runtime } from "$lib/runtime/store.svelte.ts";
  import { presentFlow, type FlowMatch } from "$lib/dual-var";
  import { flowName } from "$lib/display-labels";
  import { dimensionLabel } from "$lib/resource-id";
  import type { DualVar, DimensionValue } from "$lib/runtime/types";
  import HoverIcon from "./HoverIcon.svelte";
  import RichText from "./RichText.svelte";
  let { flow, dimensions, match, size = 22, showName = true, showQualifiers = true, showBadge = true, grow = false, nested = false,
    title, hint, onClick, onContextMenu, flowRate, rateBasis }: {
    flow: DualVar; dimensions?: DimensionValue[]; match?: FlowMatch; size?: number; showName?: boolean; showQualifiers?: boolean; showBadge?: boolean; grow?: boolean; nested?: boolean;
    title?: string; hint?: string; onClick?: (event: MouseEvent) => void; onContextMenu?: (event: MouseEvent) => void;
    flowRate?: number; rateBasis?: "solution" | "unit";
  } = $props();
  const info = $derived(presentFlow(flow, (kind, name) => runtime.localizedName(kind, name), match));
  const richLabel = $derived(flowName(flow, (kind, name) => runtime.richName(kind, name)));
  const tip = $derived([info.description, dimensionLabel(dimensions), title].filter(Boolean).join(" · "));
  const hoverHint = $derived(hint ?? title);
  const visibleQualifiers = $derived(info.qualifiers.filter(value => !showBadge || value !== info.badge));
</script>

<span class="flow-ref" class:grow data-flow-kind={info.kind} data-wildcard={info.wildcard || undefined}>
  <span class="flow-symbol">
    <HoverIcon type={info.type} name={info.name} detailKind={info.detailKind} quality={info.quality} {size}
      {flow} {match} {flowRate} {rateBasis} title={tip} hint={hoverHint} {onClick} {onContextMenu} focusable={!nested} />
    {#if info.wildcard && info.kind !== "Fluid"}<span class="wildcard" aria-label="任意品质">*</span>{/if}
  </span>
  {#if showBadge && info.badge && !(showName && info.kind === "HeatAt")}<span class="semantic-badge">{info.badge}</span>{/if}
  {#if showName}<span class="flow-name">{#if info.literal}{info.label}{:else}<RichText text={richLabel} />{/if}</span>{/if}
  {#if dimensions?.length}<span class="semantic-badge" title={dimensionLabel(dimensions)}>{dimensions.map(v => v.member).join(" · ")}</span>{/if}
  {#if showName && showQualifiers && visibleQualifiers.length > 0}
    <span class="qualifiers">{visibleQualifiers.join(" · ")}</span>
  {/if}
</span>

<style>
  .flow-ref { display: inline-flex; align-items: center; gap: 4px; min-width: 0; max-width: 100%; overflow: hidden; vertical-align: middle; }
  .grow { flex: 1 1 88px; min-width: 0; }
  .flow-symbol { position: relative; display: inline-flex; flex: 0 0 auto; }
  /* 电力、热量和燃料等内置图标是深色剪影，深色主题下给它们单独的浅底。 */
  :global(:root:not([data-theme="light"])) .flow-symbol :global(.icon[src^="/icons/"][src$=".png"]) {
    background: var(--faint);
  }
  .flow-name { flex: 1 1 auto; min-width: 0; overflow: hidden; text-overflow: ellipsis; white-space: nowrap; }
  .flow-name :global(.rich-text) { white-space: nowrap; overflow-wrap: normal; }
  .qualifiers { flex: 0 0 auto; color: var(--muted); font-size: 10px; white-space: nowrap; }
  .semantic-badge { font-size: 9px; line-height: 1.2; color: var(--muted); border: 1px solid var(--line); border-radius: 3px; padding: 1px 2px; flex: 0 0 auto; }
  .wildcard { position: absolute; bottom: -2px; left: -2px; font: bold 11px var(--mono); padding: 0 2px; background: var(--panel); border: 1px solid var(--line); border-radius: 3px; pointer-events: none; }
</style>
