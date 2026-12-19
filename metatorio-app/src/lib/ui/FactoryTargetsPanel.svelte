<script lang="ts">
  import TargetAmount from './TargetAmount.svelte';
  import { rateUnit } from '$lib/target-rate';
  import { reorderIds } from '$lib/reorder';
  import { dndzone } from 'svelte-dnd-action';
  import { runtime } from '$lib/runtime/store.svelte';
  import type { FactoryAction, UniverseAction, FlowTarget, TargetExpression, DualVar, Location } from '$lib/runtime/types';
  import type { MechanicScope } from '$lib/runtime/mechanic-commands';
  import type { MechanicFlowSelection } from '$lib/mechanics/actions';
  import FlowRef from './FlowRef.svelte';
  import FlowRangeEditor from './FlowRangeEditor.svelte';
  import LocationPicker from './LocationPicker.svelte';
  import { flowSelectionInitial } from '$lib/mechanics/flow-selection';
  let {
    scope, targets, expressions, selectFlow, onSuggest, onAddTarget, onAmount,
    targetsOpen = $bindable(true),
  }: {
    scope: MechanicScope;
    targets: FlowTarget[];
    expressions: TargetExpression[];
    targetsOpen?: boolean;
    onAddTarget: () => void;
    onAmount: (target: FlowTarget, amount: number) => Promise<boolean>;
    selectFlow: (request: MechanicFlowSelection & {initialName?:string;initialQuality?:string}) => void;
    onSuggest?: (flow: DualVar, location?: Location) => void;
  } = $props();
  let expressionsOpen=$state(false), rows=$state<FlowTarget[]>([]);
  $effect(() => { rows=targets; });
  let exprRows=$state<TargetExpression[]>([]);
  $effect(()=>{exprRows=expressions.map(e=>({...e,terms:[...e.terms]}));});
  const timeScale=$derived(runtime.selectedProject?.settings.time_scale ?? 'seconds');
  const timeUnit=$derived(rateUnit(timeScale));

  function reader() {
    const destination = {...scope};
    return () => runtime.mechanicFactory(destination);
  }
  function writer() {
    const destination={...scope};
    return (normal: FactoryAction, universe: UniverseAction) => (destination.kind === 'universe'
      ? runtime.dispatchUniverse(destination.project,destination.factory,universe)
      : runtime.send({scope:'factory',action:{project:destination.project,factory:destination.factory,action:normal}})).catch(() => {});
  }
  function choose(title: string, current: DualVar | undefined, apply: (flow:DualVar) => void) {
    selectFlow({title,...flowSelectionInitial(current),onSelectFlow:apply});
  }
  function setTarget(target:FlowTarget, flow:DualVar, location=target.location) {
    return writer()({target:{'set-flow':{target:target.id,flow}}},{'set-target-flow':{target:target.id,flow:{location:location ?? runtime.universeAddLocation,flow}}});
  }
  function editTarget(target:FlowTarget) {
    const send=writer(), location=target.location ?? runtime.universeAddLocation;
    choose('更改目标流',target.flow,flow => send({target:{'set-flow':{target:target.id,flow}}},{'set-target-flow':{target:target.id,flow:{location,flow}}}));
  }
  function editTerm(expression:number, term:TargetExpression['terms'][number], next?:DualVar, location=term.location) {
    const send=writer(), loc=location ?? runtime.universeAddLocation;
    const apply=(flow:DualVar) => send({'target-expression':{'set-term-flow':{expression,term:term.id,flow}}},{'set-target-expression-term-flow':{expression,term:term.id,flow:{location:loc,flow}}});
    if (next) apply(next); else choose('更改目标表达式的流',term.flow,apply);
  }
  function addTerm(expression:number) {
    const send=writer(), location=runtime.universeAddLocation;
    choose('添加目标表达式项',undefined,flow => send({'target-expression':{'add-term':{expression,term:{id:0,flow,coefficient:1}}}},{'add-target-expression-term':{expression,flow:{location,flow}}}));
  }
  async function reorder(event:CustomEvent<{items:FlowTarget[]}>) {
    rows=event.detail.items;
    const send=writer(),read=reader(),order=event.detail.items.map(t=>t.id);
    await reorderIds(order, () => read()?.targets ?? [],
      (target,position) => send({target:{reorder:{target,position}}},{'reorder-target':{target,position}}));
  }
</script>
<section class="panel targets-panel" data-guide="targets">
  <button class="title panel-toggle" aria-expanded={targetsOpen} onclick={() => targetsOpen=!targetsOpen}>
    <span class="toggle-label">
      <span class="chev">{targetsOpen?'▾':'▸'}</span>
      生产目标
      <span class="unit-badge" title={`目标数量按当前项目时间刻度计算（${timeUnit}）`}>{timeUnit}</span>
      <span class="count">{targets.length}</span>
    </span>
  </button>
  {#if targetsOpen}
    <div class="rows" use:dndzone={{items:rows,type:`targets-${scope.kind ?? 'factory'}-${scope.factory}`,flipDurationMs:120}} onconsider={e=>rows=e.detail.items} onfinalize={reorder}>
      {#each rows as target (target.id)}
        <div class="row-item target-row">
          {#if target.location}<LocationPicker value={target.location} label="目标地点" onChange={location=>setTarget(target,target.flow,location)} />{/if}
          <FlowRef flow={target.flow} title="左键更改流 · 右键查看建议" grow showQualifiers={false} showBadge={!(typeof target.flow==='object' && 'Fluid' in target.flow)} size={26} onClick={()=>editTarget(target)} onContextMenu={()=>onSuggest?.(target.flow,target.location)} />
          <FlowRangeEditor flow={target.flow} onChange={flow=>setTarget(target,flow)} />
          <span class="target-value">
            <TargetAmount {target} {onAmount} />
            <button class="icon-btn danger" aria-label="移除目标" title="移除目标" onclick={()=>writer()({target:{remove:{target:target.id}}},{'remove-target':{target:target.id}})}>×</button>
          </span>
        </div>
      {/each}
    </div>
    <button class="btn block" onclick={onAddTarget}>+ 添加目标</button>
  {/if}
</section>
<section class="panel expression-panel">
  <button class="title panel-toggle" aria-expanded={expressionsOpen} onclick={()=>expressionsOpen=!expressionsOpen}>
    <span class="toggle-label">
      <span class="chev">{expressionsOpen?'▾':'▸'}</span>
      目标表达式 <span class="count">{expressions.length}</span>
    </span>
  </button>
  {#if expressionsOpen}
    <div use:dndzone={{items:exprRows,type:`expressions-${scope.kind??'factory'}-${scope.factory}`,flipDurationMs:120}} onconsider={e=>exprRows=e.detail.items} onfinalize={async e=>{
      exprRows=e.detail.items;const send=writer(),read=reader(),order=exprRows.map(e=>e.id);
      await reorderIds(order, () => read()?.target_expressions ?? [],
        (expression,position) => send({'target-expression':{reorder:{expression,position}}},{'reorder-target-expression':{expression,position}}));
    }}>
    {#each exprRows as expression (expression.id)}
      <div class="expr-card">
        <div class="row-item expr-head"><label class="expr-const">常数 <input class="num" type="number" aria-label="目标表达式常数" value={expression.constant} onchange={e=>{const constant=Number(e.currentTarget.value);if(Number.isFinite(constant))writer()({'target-expression':{'set-constant':{expression:expression.id,constant}}},{'set-target-expression-constant':{expression:expression.id,constant}})}} /></label>
          <button class="icon-btn danger" title="移除表达式" onclick={()=>writer()({'target-expression':{remove:{expression:expression.id}}},{'remove-target-expression':{expression:expression.id}})}>×</button></div>
        <div use:dndzone={{items:expression.terms,type:`expression-terms-${expression.id}`,flipDurationMs:120}} onconsider={e=>expression.terms=e.detail.items} onfinalize={async e=>{
          expression.terms=e.detail.items; const send=writer(),read=reader(),id=expression.id,order=expression.terms.map(t=>t.id);
          await reorderIds(order, () => read()?.target_expressions.find(e=>e.id===id)?.terms ?? [],
            (term,position) => send({'target-expression':{'reorder-term':{expression:id,term,position}}},{'reorder-target-expression-term':{expression:id,term,position}}));
        }}>
        {#each expression.terms as term (term.id)}
          <div class="row-item expr-term">
            {#if term.location}<LocationPicker value={term.location} label="表达式项地点" onChange={location=>editTerm(expression.id,term,term.flow,location)} />{/if}
            <FlowRef flow={term.flow} grow size={20} hint="点击更改表达式流" onClick={()=>editTerm(expression.id,term)} />
            <FlowRangeEditor flow={term.flow} onChange={flow=>editTerm(expression.id,term,flow)} />
            <input class="num" type="number" aria-label="表达式系数" value={term.coefficient} onchange={e=>{const coefficient=Number(e.currentTarget.value);if(Number.isFinite(coefficient))writer()({'target-expression':{'set-term-coefficient':{expression:expression.id,term:term.id,coefficient}}},{'set-target-expression-term-coefficient':{expression:expression.id,term:term.id,coefficient}})}} />
            <button class="icon-btn danger" title="移除项" onclick={()=>writer()({'target-expression':{'remove-term':{expression:expression.id,term:term.id}}},{'remove-target-expression-term':{expression:expression.id,term:term.id}})}>×</button>
          </div>
        {/each}
        </div>
        <button class="btn block" onclick={()=>addTerm(expression.id)}>+ 添加项</button>
      </div>
    {/each}
    </div>
    {#if !exprRows.length}<div class="empty-hint">目标表达式 = 常数 + Σ(流 × 系数)</div>{/if}
    <button class="btn block" onclick={()=>writer()({'target-expression':{add:{expression:{id:0,constant:0,terms:[]}}}},'add-target-expression')}>+ 添加表达式</button>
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
    flex: 0 0 auto;
  }
  .panel-toggle {
    width: 100%;
    display: block;
    margin: 0;
    padding: 0;
    color: var(--text);
    background: none;
    border: 0;
    font: inherit;
    text-align: left;
    cursor: pointer;
  }
  .panel-toggle[aria-expanded="true"] { margin-bottom: 10px; }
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
  .unit-badge {
    padding: 1px 6px;
    color: var(--muted);
    background: var(--panel-elev);
    border: 1px solid var(--line);
    border-radius: 999px;
    font-family: var(--mono);
    font-size: 11px;
    font-weight: 600;
    letter-spacing: 0;
  }
  .target-value .icon-btn {
    opacity: 0.65;
  }
  .row-item:hover .target-value .icon-btn,
  .row-item:focus-within .target-value .icon-btn {
    opacity: 1;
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
  .target-row {
    padding-inline: 0;
  }
  .target-row :global(.flow-ref) {
    min-width: min(82px, 100%);
  }
  .target-value {
    display: inline-flex;
    align-items: center;
    gap: 4px;
    margin-left: auto;
  }
  .num {
    width: 68px;
    min-width: 0;
    min-height: 26px;
    padding: 0 6px;
    color: var(--text);
    background: var(--input-bg);
    border: 1px solid var(--line-strong);
    border-radius: var(--radius-sm);
    font-family: var(--mono);
    font-size: 10.5px;
    text-align: right;
    transition: border-color var(--transition-fast), box-shadow var(--transition-fast);
  }
  .num:focus {
    border-color: var(--accent);
    outline: none;
    box-shadow: 0 0 0 1px var(--accent);
  }
  .expr-card {
    padding: 8px;
    margin-bottom: 8px;
    background: var(--panel-elev);
    border: 1px solid var(--line);
    border-radius: var(--radius-sm);
  }
  .expr-head {
    justify-content: space-between;
    padding-bottom: 6px;
    margin-bottom: 4px;
    border-bottom: 1px solid var(--line);
  }
  .expr-const {
    display: inline-flex;
    align-items: center;
    gap: 6px;
    color: var(--muted);
    font-size: 11px;
    font-weight: 550;
  }
  .expr-card > .btn.block,
  .panel > .btn.block {
    margin-top: 6px;
  }
  .empty-hint {
    padding: 12px 4px;
    color: var(--faint);
    font-size: 11px;
    line-height: 1.55;
  }
  @media (max-width: 1360px) {
    .row-item {
      gap: 5px;
    }
    .num {
      width: 60px;
    }
  }
</style>
