<script lang="ts">
  import { untrack } from 'svelte';
  import { reorderIds } from '$lib/reorder';
  import {dndzone} from 'svelte-dnd-action';
  import { runtime, type EditGuard } from '$lib/runtime/store.svelte';
  import type { DualVar, LocatedDualVar, UniverseAction, UniverseDocument } from '$lib/runtime/types';
  import { flowSelectionInitial } from '$lib/mechanics/flow-selection';
  import type { MechanicFlowSelection } from '$lib/mechanics/actions';
  import { DISABLED_RESOURCE_PENALTY, sourceKey } from '$lib/external-input-shortcuts';
  import { presentFlow } from '$lib/dual-var';
  import ExternalCost from './ExternalCost.svelte';
  import type { PlanningInputs } from "$lib/planning-inputs.svelte";
  import SupplyActions from "./SupplyActions.svelte";
  import FlowRef from './FlowRef.svelte';
  import FlowRangeEditor from './FlowRangeEditor.svelte';
  import LocationIcon from './LocationIcon.svelte';
  import LocationPicker from './LocationPicker.svelte';
  let {project, universe, selectFlow, planningInputs, open = $bindable(true)}: {planningInputs:PlanningInputs;project:number;universe:UniverseDocument;selectFlow:(request:MechanicFlowSelection)=>void;open?:boolean}=$props();
  let sources=$state<LocatedDualVar[]>([]), loading=$state(false), error=$state('');
  let pending=$state<Record<string,boolean>>({});
  const key=(flow:LocatedDualVar)=>sourceKey(flow.flow,flow.location);
  const inputs=$derived(universe.external_inputs??[]);
  const inputKeys=$derived(new Set(inputs.map(input=>key(input.flow))));
  const projectId=$derived(project);
  const universeId=$derived(universe.id);
  const environmentKey=$derived(runtime.mechanicEnvironmentKey({project:projectId,factory:universeId,kind:'universe'}));
  let dragInputs=$state<typeof universe.external_inputs>([]);
  $effect(()=>{dragInputs=inputs;});
  const implicit=$derived(sources.filter(flow=>!inputKeys.has(key(flow))));
  $effect(()=>{
    const p=projectId,u=universeId;
    void environmentKey; void runtime.flowRevision;
    let alive=true;loading=true;error='';sources=[];
    untrack(()=>runtime.loadUniversePreview(p,u)).then(preview=>{if(alive)sources=preview.sources;}).catch(e=>{if(alive)error=String(e);}).finally(()=>{if(alive)loading=false;});
    return ()=>{alive=false;};
  });
  function writer() {
    const p = project, u = universe.id;
    return (action: UniverseAction) => runtime.dispatchUniverse(p, u, action);
  }
  const label=(flow:DualVar)=>presentFlow(flow,(k,n)=>runtime.localizedName(k,n)).description;
  function choose(input: typeof inputs[number]) {
    const commands = planningInputs, expected = runtime.captureEdit(project), location = input.flow.location;
    selectFlow({
      ...flowSelectionInitial(input.flow.flow),
      title: "更改外部输入流",
      onSelectFlow: flow => { void commands.setInputFlow(input.id, flow, expected, location); },
    });
  }
  async function promote(flow:LocatedDualVar,penalty:number,expected?:EditGuard){
    const token=`${project}:${universe.id}:${key(flow)}`;
    if(pending[token]||inputKeys.has(key(flow)))return;
    pending[token]=true;
    try {
      await planningInputs.setCost(flow.flow, penalty, flow.location, expected);
    } finally {
      delete pending[token];
    }
  }
</script>
<section class="inputs-panel" aria-label="外部输入" data-guide="inputs">
  <button class="title panel-toggle" aria-expanded={open} onclick={()=>open=!open}>
    <span class="toggle-label">
      <span class="chev">{open?'▾':'▸'}</span>
      外部输入 <span class="count">{inputs.length}</span>
    </span>
  </button>
  {#if open}
    <SupplyActions inputs={planningInputs} />
    {#if dragInputs.length > 0}
      <div class="list-head" aria-hidden="true">
        <span>外部来源</span>
        <span class="list-head-cost">成本</span>
      </div>
    {/if}
    <div class="rows" use:dndzone={{items:dragInputs,type:`universe-inputs-${project}-${universe.id}`,flipDurationMs:120}} onconsider={e=>dragInputs=e.detail.items} onfinalize={async e=>{
      dragInputs=e.detail.items;const send=writer(),p=project,u=universe.id,order=dragInputs.map(i=>i.id);
      await reorderIds(order, () => runtime.document?.projects.find(e=>e.id===p)?.universes?.find(e=>e.id===u)?.external_inputs ?? [],
        (input,position) => send({'reorder-external-input':{input,position}}));
    }}>
    {#each dragInputs as input (input.id)}
      <div class="input-row" data-external-input-id={input.id}>
        <LocationPicker {project} value={input.flow.location} label="外部输入地点"
          onChange={(location, expected) => planningInputs.setInputFlow(input.id, input.flow.flow, expected, location)} />
        <FlowRef flow={input.flow.flow} grow showQualifiers={false} size={22} showBadge={!(typeof input.flow.flow==='object'&&'Fluid' in input.flow.flow)} hint="点击更改外部输入流" onClick={()=>choose(input)} />
        <FlowRangeEditor {project} flow={input.flow.flow}
          onChange={(flow, expected) => planningInputs.setInputFlow(input.id, flow, expected, input.flow.location)} />
        {#if input.penalty===DISABLED_RESOURCE_PENALTY}<span class="chip">已禁用</span>{/if}
        <ExternalCost {project} compact flow={input.flow.flow} label={label(input.flow.flow)} penalty={input.penalty}
          onPrice={(penalty, expected) => planningInputs.setInputPrice(input.id, penalty, expected)} />
        <span class="row-actions">
          <button class="icon-btn danger" aria-label="移除外部输入" title="移除覆盖；若环境提供该资源，将恢复免费输入" onclick={()=>writer()({'remove-external-input':{input:input.id}}).catch(()=>{})}>×</button>
        </span>
      </div>
    {/each}
    </div>
    {#if loading}<div class="empty-hint">读取环境来源…</div>{/if}
    {#if error}<div class="error" role="status">{error}</div>{/if}
    {#if implicit.length}
      <details open={implicit.length <= 6}>
        <summary class="implicit-hint">环境免费提供（{implicit.length}）</summary>
        {#each implicit as flow (key(flow))}
          <div class="input-row implicit">
            <LocationIcon location={flow.location} size={20}/><FlowRef flow={flow.flow} grow showQualifiers={false} size={22}/>
            <ExternalCost {project} compact flow={flow.flow} label={label(flow.flow)}
              disabled={pending[`${project}:${universe.id}:${key(flow)}`]}
              onPrice={(penalty, expected) => promote(flow, penalty, expected)} />
            <span class="row-actions">
              <button class="icon-btn" aria-label="设为手动外部输入" disabled={pending[`${project}:${universe.id}:${key(flow)}`]} onclick={()=>promote(flow,0).catch(()=>{})}>+</button>
              <button class="icon-btn danger" aria-label={`禁用环境资源：${label(flow.flow)}`} title="将该地点的外部输入成本设为 10¹²" disabled={pending[`${project}:${universe.id}:${key(flow)}`]} onclick={()=>promote(flow,DISABLED_RESOURCE_PENALTY).catch(()=>{})}>⊘</button>
            </span>
          </div>
        {/each}
      </details>
    {/if}
  {/if}
</section>
<style>
  .inputs-panel {
    padding: 14px 16px;
    background: transparent;
    border: 0;
    border-bottom: 0;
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
  .rows {
    display: grid;
    gap: 1px;
    margin-bottom: 10px;
  }
  .input-row {
    min-width: 0;
    min-height: 32px;
    display: flex;
    align-items: center;
    flex-wrap: wrap;
    gap: 5px;
    padding: 4px 6px;
    border: 1px solid transparent;
    border-radius: var(--radius-sm);
    transition: background var(--transition-fast), border-color var(--transition-fast);
  }
  .input-row:hover,
  .input-row:focus-within {
    background: var(--card-hover);
    border-color: var(--line);
  }
  .input-row.implicit {
    border-style: dashed;
    border-color: var(--accent-line);
    background: color-mix(in srgb, var(--panel) 92%, var(--accent) 4%);
    margin: 2px 0;
  }
  .row-actions {
    display: inline-flex;
    align-items: center;
    gap: 2px;
    flex: 0 0 auto;
    opacity: 0.65;
    transition: opacity var(--transition-fast);
  }
  .input-row:hover .row-actions,
  .input-row:focus-within .row-actions {
    opacity: 1;
  }
  .row-actions .icon-btn {
    width: 24px;
    height: 24px;
    min-width: 24px;
    min-height: 24px;
    font-size: 12px;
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
    .input-row {
      gap: 4px;
    }
  }
</style>
