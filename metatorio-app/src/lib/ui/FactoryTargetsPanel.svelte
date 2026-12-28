<script lang="ts">
  import TargetAmount from './TargetAmount.svelte';
  import { rateUnit } from '$lib/target-rate';
  import { reorderIds } from '$lib/reorder';
  import { dndzone } from 'svelte-dnd-action';
  import { dragOrigin } from './drag';
  import { runtime, type EditGuard } from '$lib/runtime/store.svelte';
  import type { TableEdit } from '$lib/runtime/table-message';
  import type { FlowTarget, TargetExpression, DualVar, Location } from '$lib/runtime/types';
  import type { PlanningInputs } from '$lib/planning-inputs.svelte';
  import { beginEdit, continueEdit, editGuard, sameEdit } from './edit-guard';
  import { publishedValue, underflowed } from './input';
  import type { MechanicFlowSelection } from '$lib/mechanics/actions';
  import FlowRef from './FlowRef.svelte';
  import FlowRangeEditor from './FlowRangeEditor.svelte';
  import LocationPicker from './LocationPicker.svelte';
  import { flowSelectionInitial } from '$lib/mechanics/flow-selection';
  let {
    inputs, targets, expressions, selectFlow, onSuggest, onAddTarget,
    targetsOpen = $bindable(true),
  }: {
    inputs: PlanningInputs;
    targets: FlowTarget[];
    expressions: TargetExpression[];
    targetsOpen?: boolean;
    onAddTarget: () => void;
    selectFlow: (request: MechanicFlowSelection & {initialName?:string;initialQuality?:string}) => void;
    onSuggest?: (flow: DualVar, location?: Location) => void;
  } = $props();
  const scope = $derived(inputs.scope);
  let expressionsOpen=$state(false), rows=$state<FlowTarget[]>([]);
  $effect(() => { rows=targets; });
  let exprRows=$state<TargetExpression[]>([]);
  function resetExpressions() {
    exprRows=expressions.map(e=>({...e,terms:[...e.terms]}));
  }
  $effect(resetExpressions);
  const timeScale=$derived(runtime.projectFor(scope)?.settings.time_scale ?? 'seconds');
  const timeUnit=$derived(rateUnit(timeScale));

  function reader() {
    const destination = {...scope};
    return () => runtime.mechanicFactory(destination);
  }
  function choose(title: string, current: DualVar | undefined, apply: (flow:DualVar) => void) {
    selectFlow({title,...flowSelectionInitial(current),onSelectFlow:apply});
  }
  function setTarget(target: FlowTarget, flow: DualVar, expected?: EditGuard, location = target.location) {
    const place = location ?? runtime.universeAddLocation;
    return inputs.writeTarget(at => ({target: {'set-flow': {target: target.id, flow: at(flow, place)}}}), expected);
  }
  function editTerm(expression: number, term: TargetExpression['terms'][number], next?: DualVar,
      expected = runtime.captureEdit(scope.project), location = term.location ?? runtime.universeAddLocation) {
    const { writeTarget } = inputs;
    const id = term.id;
    const apply = (flow: DualVar) => writeTarget(at => ({
      'target-expression': {'set-term-flow': {expression, term: id, flow: at(flow, location)}},
    }), expected);
    if (next) return apply(next);
    choose('更改目标表达式的流', term.flow, apply);
  }
  function addTerm(expression: number) {
    const { writeTarget } = inputs;
    const expected = runtime.captureEdit(scope.project), location = runtime.universeAddLocation;
    choose('添加目标表达式项', undefined, flow => writeTarget(at => ({
      'target-expression': {'add-term': {expression, flow: at(flow, location), coefficient: 1}},
    }), expected));
  }
  function addExpression() {
    // Preserve the two editors' original initial constants.
    const constant = scope.kind === 'universe' ? 1 : 0;
    return inputs.writeTarget({'target-expression': {add: {constant, terms: []}}});
  }

  async function setNumber(input: HTMLInputElement, read: () => number | null, build: (value: number) => TableEdit) {
    if (!input.isConnected) return;
    const raw = input.value, value = input.valueAsNumber;
    if (!Number.isFinite(value) || underflowed(input)) {
      input.value = String(read() ?? '');
      input.setCustomValidity('请输入有效的常数或系数，清零请填 0');
      input.reportValidity();
      input.setCustomValidity('');
      return;
    }
    const expected = editGuard(input, scope.project);
    const receipt = await inputs.writeTarget(build(value), expected);
    if (!sameEdit(input, expected, raw)) return;
    if (receipt) continueEdit(input, expected, raw, receipt);
    input.value = String(read() ?? '');
  }

  const capture = () => runtime.captureEdit(scope.project);
  const targetDrag = dragOrigin(capture, () => { rows = targets; });
  const expressionDrag = dragOrigin(capture, resetExpressions);
  function reorder(expected: EditGuard, order: number[], read: () => {id: number}[], move: (id: number, position: number) => TableEdit) {
    return reorderIds(order, read, (id, position) =>
      inputs.writeTarget(move(id, position), expected)).catch(() => {});
  }
</script>
<section class="panel targets-panel" data-guide="targets">
  <button class="title panel-toggle" aria-expanded={targetsOpen} onclick={() => targetsOpen=!targetsOpen}>
    <span class="toggle-label">
      <span class="chev">{targetsOpen?'▾':'▸'}</span>
      生产目标
      <span class="unit-badge" title={`目标数量按当前工厂时间刻度计算（${timeUnit}）`}>{timeUnit}</span>
      <span class="count">{targets.length}</span>
    </span>
  </button>
  {#if targetsOpen}
    <div class="rows" use:dndzone={{items:rows,type:`targets-${scope.kind ?? 'factory'}-${scope.factory}`,flipDurationMs:120}}
      onconsider={e => { if (targetDrag.consider(e.detail.info, targets)) rows = e.detail.items; }}
      onfinalize={e => targetDrag.finalize(e.detail.info, targets, expected => {
        rows = e.detail.items;
        const read = reader();
        return reorder(expected, rows.map(t => t.id), () => read()?.targets ?? [],
          (target, position) => ({target: {reorder: {target, position}}}));
      })}>
      {#each rows as target (target.id)}
        <div class="row-item target-row">
          {#if target.location}<LocationPicker project={scope.project} value={target.location} label="目标地点" onChange={(location, expected)=>setTarget(target,target.flow,expected,location)} />{/if}
          <FlowRef flow={target.flow} title={onSuggest ? "左键更改流 · 右键查看建议" : "左键更改流"} grow showQualifiers={false} showBadge={!(typeof target.flow==='object' && 'Fluid' in target.flow)} size={26} onClick={()=>inputs.editTarget(target)} onContextMenu={onSuggest ? ()=>onSuggest?.(target.flow,target.location) : undefined} />
          <FlowRangeEditor project={scope.project} flow={target.flow} onChange={(flow, expected)=>setTarget(target,flow,expected)} />
          <span class="target-value">
            <TargetAmount {target} {inputs} />
            <button class="icon-btn danger" aria-label="移除目标" title="移除目标" onclick={()=>inputs.writeTarget({target:{remove:{target:target.id}}})}>×</button>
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
    <div use:dndzone={{items:exprRows,type:`expressions-${scope.kind??'factory'}-${scope.factory}`,flipDurationMs:120}}
      onconsider={e => { if (expressionDrag.consider(e.detail.info, expressions)) exprRows = e.detail.items; }}
      onfinalize={e => expressionDrag.finalize(e.detail.info, expressions, expected => {
        exprRows = e.detail.items;
        const read = reader();
        return reorder(expected, exprRows.map(e => e.id), () => read()?.target_expressions ?? [],
          (expression, position) => ({'target-expression': {reorder: {expression, position}}}));
      })}>
    {#each exprRows as expression (expression.id)}
      <div class="expr-card">
        <div class="row-item expr-head">
          <label class="expr-const">常数
            <input class="num" type="number" aria-label="目标表达式常数" use:publishedValue={expression.constant}
              onfocus={e => beginEdit(e.currentTarget, scope.project)}
              onchange={e => setNumber(e.currentTarget, () => expression.constant, constant => ({
                'target-expression': {'set-constant': {expression: expression.id, constant}},
              }))} />
          </label>
          <button class="icon-btn danger" title="移除表达式" onclick={()=>inputs.writeTarget({'target-expression':{remove:{expression:expression.id}}})}>×</button>
        </div>
        <div use:dndzone={{items:expression.terms,type:`expression-terms-${expression.id}`,flipDurationMs:120}}
          onconsider={e => { if (expressionDrag.consider(e.detail.info, expressions)) expression.terms = e.detail.items; }}
          onfinalize={e => expressionDrag.finalize(e.detail.info, expressions, expected => {
            expression.terms = e.detail.items;
            const read = reader(), id = expression.id;
            return reorder(expected, expression.terms.map(t => t.id), () => read()?.target_expressions.find(e => e.id === id)?.terms ?? [],
              (term, position) => ({
                'target-expression': {'reorder-term': {expression: id, term, position}},
              }));
          })}>
        {#each expression.terms as term (term.id)}
          <div class="row-item expr-term">
            {#if term.location}<LocationPicker project={scope.project} value={term.location} label="表达式项地点" onChange={(location, expected)=>editTerm(expression.id,term,term.flow,expected,location)} />{/if}
            <FlowRef flow={term.flow} grow size={20} hint="点击更改表达式流" onClick={()=>editTerm(expression.id,term)} />
            <FlowRangeEditor project={scope.project} flow={term.flow} onChange={(flow, expected)=>editTerm(expression.id,term,flow,expected)} />
            <input class="num" type="number" aria-label="表达式系数" use:publishedValue={term.coefficient}
              onfocus={e => beginEdit(e.currentTarget, scope.project)}
              onchange={e => setNumber(e.currentTarget, () => term.coefficient, coefficient => ({
                'target-expression': {'set-term-coefficient': {expression: expression.id, term: term.id, coefficient}},
              }))} />
            <button class="icon-btn danger" title="移除项" onclick={()=>inputs.writeTarget({'target-expression':{'remove-term':{expression:expression.id,term:term.id}}})}>×</button>
          </div>
        {/each}
        </div>
        <button class="btn block" onclick={()=>addTerm(expression.id)}>+ 添加项</button>
      </div>
    {/each}
    </div>
    {#if !exprRows.length}<div class="empty-hint">目标表达式 = 常数 + Σ(流 × 系数)</div>{/if}
    <button class="btn block" onclick={addExpression}>+ 添加表达式</button>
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
