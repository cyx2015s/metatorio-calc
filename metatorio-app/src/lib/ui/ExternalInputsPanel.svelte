<script lang="ts">
  import { untrack } from "svelte";
  import { dndzone } from "svelte-dnd-action";
  import { dragOrigin } from "./drag";
  import { runtime, type EditGuard } from "$lib/runtime/store.svelte";
  import { scopeKey } from "$lib/runtime/solve-versions";
  import type { DualVar, LocatedDualVar, ProductionTable } from "$lib/runtime/types";
  import type { PlanningInputs } from "$lib/planning-inputs.svelte";
  import SupplyActions from "./SupplyActions.svelte";
  import FlowRef from "./FlowRef.svelte";
  import { sourceKey, DISABLED_RESOURCE_PENALTY } from "$lib/external-input-shortcuts";
  import type { FlowSelection } from "$lib/mechanics/flow-selection";
  import { presentFlow } from "$lib/dual-var";
  import FlowRangeEditor from "./FlowRangeEditor.svelte";
  import ExternalCost from "./ExternalCost.svelte";
  import LocationIcon from "./LocationIcon.svelte";
  import LocationPicker from "./LocationPicker.svelte";

  let {
    table,
    selectFlow,
    inputs,
    open = $bindable(true),
  }: {
    open?: boolean;
    inputs: PlanningInputs;
    table: ProductionTable;
    selectFlow: (request: FlowSelection) => void;
  } = $props();

  type Input = ProductionTable["external_inputs"][number];
  type Source = Pick<Input, "flow" | "location">;
  const project = $derived(inputs.scope.project);
  const universe = $derived(inputs.scope.target.universe);
  const compact = $derived(universe != null);
  const owner = $derived(scopeKey(project, inputs.scope.target));
  const externalInputs = $derived(table.external_inputs);

  // 普通工厂随选择刷新缓存。宇宙的环境来源取决于整张表涉及的地点，按求解版本读取。
  const environment = $derived(universe == null ? undefined : runtime.universeSourceKey(project, universe));
  let locatedSources = $state.raw<LocatedDualVar[]>([]);
  let loading = $state(false);
  let error = $state("");
  $effect(() => {
    const id = universe;
    if (id == null) return;
    void environment;
    void runtime.flowRevision;
    let alive = true;
    loading = true;
    error = "";
    locatedSources = [];
    untrack(() => runtime.loadUniverseSources(project, id))
      .then(values => { if (alive) locatedSources = values; })
      .catch(reason => { if (alive) error = String(reason); })
      .finally(() => { if (alive) loading = false; });
    return () => { alive = false; };
  });

  const keyOf = ({ flow, location }: Source) => sourceKey(flow, location);
  const inputKeys = $derived(new Set(externalInputs.map(keyOf)));
  const implicitInputs = $derived.by(() => {
    const sources: Source[] = universe == null
      ? runtime.implicitSourcesCache.map(flow => ({ flow }))
      : locatedSources;
    return sources.filter(source => !inputKeys.has(keyOf(source)));
  });
  const pending = $state<Record<string, boolean>>({});
  async function promote(source: Source, penalty: number, expected?: EditGuard) {
    const key = keyOf(source);
    if (pending[key] || inputKeys.has(key)) return;
    pending[key] = true;
    try {
      await inputs.setCost(source.flow, penalty, source.location, expected);
    } finally {
      delete pending[key];
    }
  }

  let dragInputs = $state<Input[]>([]);
  $effect(() => { dragInputs = externalInputs; });
  const drag = dragOrigin(() => inputs.startInputDrag(), () => { dragInputs = externalInputs; });

  function flowLabel(flow: DualVar): string {
    return presentFlow(flow, (kind, name) => runtime.localizedName(kind, name)).description;
  }

  function editExternalInput({ id, flow, location }: Input) {
    const commands = inputs, expected = runtime.captureEdit(project);
    selectFlow({
      title: "更改外部输入流",
      respectAccessibility: false,
      initialFlow: flow,
      onSelectFlow: next => { void commands.setInputFlow(id, next, expected, location); },
    });
  }
</script>

<section class="panel inputs-panel" aria-label="外部输入" data-guide="inputs">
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
      use:dndzone={{ items: dragInputs, type: `inputs-${owner}`, flipDurationMs: 120 }}
      onconsider={({ detail }) => {
        if (drag.consider(detail.info, externalInputs)) dragInputs = detail.items;
      }}
      onfinalize={({ detail }) => drag.finalize(detail.info, externalInputs, commit => {
        dragInputs = detail.items;
        return commit(dragInputs.map(input => input.id));
      })}
    >
      {#each dragInputs as input (input.id)}
        {@const fluidRange = typeof input.flow === "object" && "Fluid" in input.flow}
        {@const label = flowLabel(input.flow)}
        {@const disabled = input.penalty === DISABLED_RESOURCE_PENALTY}
        <div class="row-item input-row" data-external-input-id={input.id}>
          {#if input.location}
            <LocationPicker {project} value={input.location} label="外部输入地点"
              onChange={(location, expected) => inputs.setInputFlow(input.id, input.flow, expected, location)} />
          {/if}
          <FlowRef
            flow={input.flow}
            grow
            showQualifiers={false}
            size={compact ? 22 : 26}
            showBadge={!fluidRange}
            title="外部输入 · 点击更改"
            onClick={() => editExternalInput(input)}
          />
          {#if disabled}<span class="chip" title="使用极高成本抑制该来源">已禁用</span>{/if}
          {#if fluidRange}
            <FlowRangeEditor flow={input.flow} {project}
              onChange={(flow, expected) => inputs.setInputFlow(input.id, flow, expected, input.location)} />
            {#if !compact}<span class="cost-inline" aria-hidden="true">成本</span>{/if}
          {/if}
          <ExternalCost {project} {compact} flow={input.flow} {label} penalty={input.penalty}
            onPrice={(value, expected) => inputs.setInputPrice(input.id, value, expected)} />
          <span class="row-actions">
            {#if disabled}
              <button
                class="icon-btn"
                aria-label={`撤销禁用：${label}`}
                title="移除极高成本覆盖，当前环境若提供该资源则恢复免费输入"
                onclick={() => inputs.removeInput(input.id)}
              >↶</button>
            {/if}
            <button
              class="icon-btn danger"
              title={`移除外部输入「${label}」，若环境提供该资源则恢复免费输入`}
              aria-label="移除外部输入"
              onclick={() => inputs.removeInput(input.id)}
            >×</button>
          </span>
        </div>
      {/each}
    </div>
    {#if loading}<div class="empty-hint">读取环境来源…</div>{/if}
    {#if error}<div class="error" role="status">{error}</div>{/if}
    {#if implicitInputs.length > 0}
      <details open={implicitInputs.length <= 6}>
        <summary class="implicit-hint">环境免费提供（{implicitInputs.length}）</summary>
        <div class="rows">
          {#each implicitInputs as source (keyOf(source))}
            {@const label = flowLabel(source.flow)}
            {@const disabled = pending[keyOf(source)]}
            <div class="row-item input-row implicit" class:one-line={!compact}>
              {#if source.location}<LocationIcon location={source.location} size={20} />{/if}
              <FlowRef
                flow={source.flow}
                grow
                showQualifiers={false}
                size={compact ? 22 : 24}
                title="环境自带 · 严格供给下也免费"
              />
              <ExternalCost {project} {compact} flow={source.flow} {label} {disabled}
                onPrice={(value, expected) => promote(source, value, expected)} />
              <span class="row-actions">
                <button
                  class="icon-btn"
                  title={`以零成本把「${label}」保存为手动外部输入`}
                  aria-label="设为手动外部输入"
                  {disabled}
                  onclick={() => promote(source, 0)}
                >+</button>
                <button
                  class="icon-btn danger"
                  aria-label={`禁用环境资源：${label}`}
                  title="将外部输入成本设为 10¹²，优先使用其他来源"
                  {disabled}
                  onclick={() => promote(source, DISABLED_RESOURCE_PENALTY)}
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
    margin: 2px 0 4px;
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

  .empty-hint {
    padding: 12px 4px;
    color: var(--faint);
    font-size: 11px;
    line-height: 1.55;
  }

  .error {
    color: var(--danger);
    font-size: 11px;
    margin: 6px 0;
  }

  @media (max-width: 1360px) {
    .row-item { gap: 5px; }
  }
</style>
