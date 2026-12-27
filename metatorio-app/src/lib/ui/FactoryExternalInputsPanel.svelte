<script lang="ts">
  import { dndzone, type DndEvent } from "svelte-dnd-action";
  import { dragOrigin } from "./drag";
  import { runtime, type EditGuard } from "$lib/runtime/store.svelte.ts";
  import type {
    DualVar,
    ExternalInput,
    FactoryDocument,
    ProjectDocument,
  } from "$lib/runtime/types";
  import type { PlanningInputs } from "$lib/planning-inputs.svelte";
  import SupplyActions from "./SupplyActions.svelte";
  import FlowRef from "$lib/ui/FlowRef.svelte";
  import {
    sourceKey,
    DISABLED_RESOURCE_PENALTY,
  } from "$lib/external-input-shortcuts";
  import { flowSelectionInitial } from "$lib/mechanics/flow-selection";
  import type { MechanicFlowSelection } from "$lib/mechanics/actions";
  import { presentFlow } from "$lib/dual-var";
  import FlowRangeEditor from "./FlowRangeEditor.svelte";
  import ExternalCost from "./ExternalCost.svelte";

  let {
    project,
    factory,
    selectFlow,
    inputs,
    open = $bindable(true),
  }: {
    open?: boolean;
    inputs: PlanningInputs;
    project: ProjectDocument;
    factory: FactoryDocument;
    selectFlow: (request: MechanicFlowSelection & { respectAccessibility?: boolean }) => void;
  } = $props();

  let externalInputs = $derived(factory.external_inputs ?? []);
  let implicitInputs = $derived(runtime.implicitSourcesCache);
  const inputKeys = $derived(new Set(externalInputs.map(input => sourceKey(input.flow))));
  let implicitPromotions = $state<Record<string, boolean>>({});
  const implicitPromotionKey = (flow: DualVar) =>
    `${project.id}:${factory.id}:${sourceKey(flow)}`;

  async function promoteImplicitInput(flow: DualVar, penalty: number, expected?: EditGuard) {
    const key = implicitPromotionKey(flow);
    if (implicitPromotions[key] || inputKeys.has(sourceKey(flow))) return;
    implicitPromotions[key] = true;
    try {
      await inputs.setCost(flow, penalty, undefined, expected);
    } finally {
      delete implicitPromotions[key];
    }
  }

  let dragInputs = $state<ExternalInput[]>([]);
  $effect(() => {
    dragInputs = externalInputs;
  });

  const drag = dragOrigin(() => inputs.startInputDrag(), () => { dragInputs = externalInputs; });
  function handleInputsConsider({detail}: CustomEvent<DndEvent<ExternalInput>>) {
    if (drag.consider(detail.info, externalInputs)) dragInputs = detail.items;
  }

  function handleInputsFinalize({detail}: CustomEvent<DndEvent<ExternalInput>>) {
    return drag.finalize(detail.info, externalInputs, commit => {
      dragInputs = detail.items;
      return commit(dragInputs.map(input => input.id));
    });
  }

  /** 流的显示名：物品/流体/实体优先本地化名，否则内部 id。 */
  function flowLabel(flow: DualVar): string {
    return presentFlow(flow, (kind, name) => runtime.localizedName(kind, name)).description;
  }

  function editExternalInput(input: ExternalInput) {
    const commands = inputs, expected = runtime.captureEdit(project.id);
    selectFlow({
      title: "更改外部输入流",
      respectAccessibility: false,
      ...flowSelectionInitial(input.flow),
      onSelectFlow: flow => { void commands.setInputFlow(input.id, flow, expected); },
    });
  }
</script>

<section class="panel" aria-label="外部输入" data-guide="inputs">
  <button
    class="title panel-toggle"
    aria-expanded={open}
    onclick={() => (open = !open)}
  >
    <span class="toggle-label">
      <span class="chev">{open ? "▾" : "▸"}</span>
      外部输入 <span class="count">{externalInputs.length}</span>
    </span>
  </button>
  {#if open}
    <SupplyActions {inputs} />
    {#if externalInputs.length > 0}
      <div class="list-head" aria-hidden="true">
        <span>外部来源</span>
        <span class="list-head-cost">成本</span>
      </div>
    {/if}
    <div
      class="rows"
      use:dndzone={{ items: dragInputs, flipDurationMs: 120 }}
      onconsider={handleInputsConsider}
      onfinalize={handleInputsFinalize}
    >
      {#each dragInputs as input (input.id)}
        {@const fluidRange = typeof input.flow === "object" && "Fluid" in input.flow}
        <div class="row-item" data-external-input-id={input.id}>
          <FlowRef
            flow={input.flow}
            grow
            showQualifiers={false}
            size={26}
            showBadge={!fluidRange}
            title="外部输入 · 点击更改"
            onClick={() => editExternalInput(input)}
          />
          {#if input.penalty === DISABLED_RESOURCE_PENALTY}<span class="chip" title="使用极高成本抑制该来源">已禁用</span>{/if}
          {#if fluidRange}
            <FlowRangeEditor flow={input.flow} project={project.id}
              onChange={(flow, expected) => inputs.setInputFlow(input.id, flow, expected)} />
            <span class="cost-inline" aria-hidden="true">成本</span>
          {/if}
          <ExternalCost project={project.id} flow={input.flow} label={flowLabel(input.flow)} penalty={input.penalty}
            onPrice={(value, expected) => inputs.setInputPrice(input.id, value, expected)} />
          <span class="row-actions">
            {#if input.penalty === DISABLED_RESOURCE_PENALTY}
              <button
                class="icon-btn"
                aria-label={`撤销禁用：${flowLabel(input.flow)}`}
                title="移除极高成本覆盖，当前环境若提供该资源则恢复免费输入"
                onclick={() => inputs.removeInput(input.id)}
              >↶</button>
            {/if}
            <button
              class="icon-btn danger"
              title={`移除外部输入「${flowLabel(input.flow)}」`}
              aria-label="移除外部输入"
              onclick={() => inputs.removeInput(input.id)}
            >×</button>
          </span>
        </div>
      {/each}
    </div>
    {#if implicitInputs.length > 0}
      <details open={implicitInputs.length <= 6}>
        <summary class="implicit-hint">环境免费提供（{implicitInputs.length}）</summary>
        <div class="rows">
          {#each implicitInputs as flow (JSON.stringify(flow))}
            <div class="row-item one-line implicit">
              <FlowRef
                {flow}
                grow
                showQualifiers={false}
                size={24}
                title="环境自带 · 严格供给下也免费"
              />
              <ExternalCost project={project.id} {flow} label={flowLabel(flow)}
                disabled={implicitPromotions[implicitPromotionKey(flow)]}
                onPrice={(value, expected) => promoteImplicitInput(flow, value, expected)} />
              <span class="row-actions">
                <button
                  class="icon-btn"
                  title={`以零成本把「${flowLabel(flow)}」保存为手动外部输入`}
                  aria-label="设为手动外部输入"
                  disabled={implicitPromotions[implicitPromotionKey(flow)]}
                  onclick={() => promoteImplicitInput(flow, 0).catch(() => {})}
                >+</button>
                <button
                  class="icon-btn danger"
                  aria-label={`禁用环境资源：${flowLabel(flow)}`}
                  title="将外部输入成本设为 10¹²，优先使用其他来源"
                  disabled={implicitPromotions[implicitPromotionKey(flow)]}
                  onclick={() => promoteImplicitInput(flow, DISABLED_RESOURCE_PENALTY).catch(() => {})}
                >⊘</button>
              </span>
            </div>
          {/each}
        </div>
      </details>
    {/if}
  {/if}
</section>

<style>
  .panel {
    padding: 14px 16px;
    background: transparent;
    border: 0;
    border-bottom: 1px solid var(--line);
    border-radius: 0;
    box-shadow: none;
  }

  .panel-toggle {
    width: 100%;
    display: block;
    margin: 0 0 10px;
    padding: 0;
    color: var(--text);
    background: none;
    border: 0;
    font: inherit;
    text-align: left;
    cursor: pointer;
  }

  .panel-toggle[aria-expanded="false"] { margin-bottom: 0; }

  .panel-toggle:hover {
    color: var(--text);
  }

  .panel-toggle:hover .chev {
    color: var(--text);
  }

  .toggle-label {
    width: 100%;
    display: flex;
    align-items: center;
    gap: 8px;
    font-size: 13px;
    font-weight: 650;
    letter-spacing: 0.06em;
  }

  .chev {
    width: 9px;
    flex: 0 0 auto;
    color: var(--faint);
    font-size: 11px;
    transition: color var(--transition-fast);
  }

  .panel-toggle .count {
    margin-left: auto;
    color: var(--faint);
    font-family: var(--mono);
    font-size: 11px;
    font-weight: 500;
    letter-spacing: 0;
  }

  .rows:empty { display: none; }
  .rows {
    display: grid;
    gap: 1px;
    margin-bottom: 10px;
  }

  .row-item {
    min-width: 0;
    min-height: 32px;
    display: flex;
    align-items: center;
    flex-wrap: wrap;
    gap: 7px;
    padding: 3px 6px;
    border: 1px solid transparent;
    border-radius: var(--radius-sm);
    transition: background var(--transition-fast), border-color var(--transition-fast);
  }

  .row-item:hover,
  .row-item:focus-within {
    background: var(--card-hover);
    border-color: var(--line);
  }

  .row-item.one-line {
    flex-wrap: nowrap;
  }

  .row-actions {
    flex: 0 0 auto;
    display: inline-flex;
    align-items: center;
    gap: 2px;
    opacity: 0.65;
    transition: opacity var(--transition-fast);
  }

  .row-item:hover .row-actions,
  .row-item:focus-within .row-actions {
    opacity: 1;
  }

  .row-actions .icon-btn {
    width: 24px;
    height: 24px;
    min-width: 24px;
    min-height: 24px;
    font-size: 12px;
  }

  .row-item.implicit {
    border-style: dashed;
    border-color: var(--accent-line);
    background: color-mix(in srgb, var(--panel) 92%, var(--accent) 4%);
  }

  .list-head {
    display: flex;
    align-items: center;
    justify-content: space-between;
    gap: 8px;
    padding: 0 6px;
    color: var(--faint);
    font-size: 11px;
    font-weight: 700;
    letter-spacing: 0.08em;
    text-transform: uppercase;
  }

  .list-head {
    margin: 2px 0 4px;
  }

  .implicit-hint {
    margin: 8px 0;
    cursor: pointer;
    color: var(--muted);
    font-size: 12px;
    font-weight: 600;
  }

  .list-head-cost {
    flex: 0 0 auto;
    padding-right: 28px;
    color: var(--muted);
  }

  .cost-inline {
    color: var(--faint);
    font-size: 9.5px;
    font-weight: 600;
    white-space: nowrap;
  }

  @media (max-width: 1360px) {
    .row-item { gap: 5px; }
  }
</style>
