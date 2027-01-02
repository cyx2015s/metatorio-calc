<script lang="ts">
  import { documentTabs } from "$lib/documents/tabs.svelte";
  import { factorioEnabled } from "$lib/runtime/games.svelte";
  import type { Snippet } from "svelte";
  import type { PlanningInputs } from "$lib/planning-inputs.svelte";
  import { runtime } from "$lib/runtime/store.svelte";
  import type { FlowTarget } from "$lib/runtime/types";
  import FlowRef from "./FlowRef.svelte";
  import ResourceSite from "./ResourceSite.svelte";
  import LocationPicker from "./LocationPicker.svelte";
  import SupplyActions from "./SupplyActions.svelte";
  import TargetAmount from "./TargetAmount.svelte";

  const documents = documentTabs();
  let {
    inputs, targets, expressions, budgets, ready, supplyCount, hasData, onData, onCreate, onAddTarget, plan,
  }: {
    inputs: PlanningInputs | null;
    targets: FlowTarget[];
    expressions: number;
    budgets: number;
    ready: boolean;
    supplyCount: number;
    hasData: boolean;
    onData: () => void;
    onCreate: () => void;
    onAddTarget: () => void;
    plan: Snippet;
  } = $props();

  const settingUp = $derived(!inputs || !hasData);
  const budgetOnly = $derived(!!budgets && !targets.length && !expressions);
  const steps = $derived(settingUp ? ["载入数据", "创建项目", "设置目标"] : [budgetOnly ? "设置预算" : "设置目标", "规划生产线", "查看结果"]);
  const active = $derived(settingUp ? Number(hasData) : Number(ready));
</script>

<div class="start-wrap">
  <section class="start" class:editing={ready && !settingUp} aria-label="开始规划">
    <ol class="steps" aria-label="规划步骤">
      {#each steps as step, i}
        <li class:complete={i < active} aria-current={i === active ? "step" : undefined}>
          <span aria-hidden="true">{i < active ? "✓" : i + 1}</span>{step}
        </li>
      {/each}
    </ol>

    {#if !hasData}
      <h1>载入异星工厂数据</h1>
      <p>选择游戏的可执行文件，读取当前版本的物品、配方和模组。</p>
      <div class="actions">
        <button class="btn primary" disabled={runtime.contextBusy} onclick={onData}>
          {runtime.contextBusy ? "正在载入…" : runtime.contexts.length ? "选择游戏数据" : "选择游戏路径"}
        </button>
        {#if !runtime.selectedProject}
          <button class="btn" onclick={() => documents.pick()}>打开已有项目</button>
        {/if}
      </div>
    {:else if !inputs}
      <h1>{runtime.selectedProject ? "创建工厂" : "创建第一个生产方案"}</h1>
      <p>{runtime.selectedProject ? "选择现有工厂，或新建一个工厂来设置生产目标。" : "新项目会自带一个空工厂，可以直接选择要生产的物品。"}</p>
      <div class="actions">
        <button class="btn primary" onclick={onCreate}>{runtime.selectedProject ? "新建工厂" : "创建新项目"}</button>
        {#if !runtime.selectedProject}
          <button class="btn" onclick={() => documents.pick()}>打开已有项目</button>
        {/if}
      </div>
    {:else}
      <div class="start-head">
        <h1>{budgetOnly ? "按预算规划" : ready ? "确认目标产量" : "你想生产什么？"}</h1>
        {#if ready}<button class="btn" onclick={onAddTarget}>+ 添加其他目标</button>{/if}
      </div>
      <p>{budgetOnly ? "未指定产品产量。若只设置了上限，停产也可能满足预算。" : ready ? "直接输入产量或算式，例如 60/min、2/s 或 45*4。" : factorioEnabled("plan") ? "选择物品或流体，设置产量，再让自动规划挑选配方和机器。" : "选择物品或流体，设置产量，再添加生产机制。"}</p>
      <div class="location">
        新增目标地点
        <LocationPicker forNew="entries" label="起步区新增地点" />
      </div>
      <div class="goals">
        {#each targets as target (target.id)}
          <div class="goal">
            <ResourceSite project={inputs.scope.project} row={target} label="起步区目标地点"
              onChange={(resource, expected) => inputs?.setTargetFlow(target.id, resource, expected)} />
            <FlowRef flow={target.flow} size={30} grow showQualifiers={false} hint="点击更换目标" onClick={() => inputs.editTarget(target)} />
            <TargetAmount {target} {inputs} large />
            <button class="btn ghost" onclick={() => inputs.editTarget(target)} title="更换目标，保留当前产量">更换</button>
          </div>
        {/each}
        {#if expressions}<span class="expressions">{expressions} 个目标表达式</span>{/if}
        {#if budgets}<span class="expressions">{budgets} 项工厂预算</span>{/if}
      </div>
      {#if !ready}
        <button class="btn pick primary" onclick={onAddTarget}>+ 选择物品或流体</button>
      {:else}
        <div class="supply">
          <strong>厂外供应 <span aria-live="polite">{supplyCount ? "已设 " + supplyCount + " 项" : "可选"}</span></strong>
          <p>可以无限使用厂外电力和热量，也可以指定外部供应的原料。</p>
          <SupplyActions {inputs} compact />
        </div>
      {/if}
      <div class="actions">
        {#if factorioEnabled("plan")}
          {@render plan()}
          <span>{ready ? "规划成功后启用严格供给。" : "添加目标或预算后即可自动规划"}</span>
        {:else}
          <span>使用「添加机制」选择生产方式，修改后会自动复算。</span>
        {/if}
      </div>
    {/if}
  </section>
</div>

<style>
  .start-wrap {
    container-type: inline-size;
    flex: 0 0 auto;
    width: 100%;
    padding-block: clamp(16px, 6vh, 76px) 16px;
  }
  .start {
    margin: 0 auto;
    width: min(100%, 540px);
    padding: clamp(14px, 5cqw, 28px);
    background: var(--panel);
    border: 1px solid var(--line);
    border-radius: 12px;
    box-shadow: var(--shadow);
  }
  .start-head {
    display: flex;
    align-items: center;
    justify-content: space-between;
    flex-wrap: wrap;
    gap: 6px;
  }
  .steps, .steps li, .steps span, .actions, .location, .goal {
    display: flex;
    align-items: center;
  }
  .steps {
    margin: 0 0 24px;
    padding: 0;
    list-style: none;
    font-size: 12px;
    color: var(--faint);
  }
  .steps li { gap: 6px; white-space: nowrap; }
  .steps li + li { flex: 1; }
  .steps li + li::before {
    content: "";
    height: 1px;
    margin-inline: 10px 4px;
    background: var(--line);
    flex: 1;
  }
  .steps span {
    width: 22px;
    height: 22px;
    justify-content: center;
    font: 600 12px var(--mono);
    border: 1px solid var(--line-strong);
    border-radius: 50%;
  }
  .steps [aria-current] { font-weight: 650; color: var(--accent); }
  .steps [aria-current] span {
    color: var(--accent-ink);
    border-color: var(--accent);
    background: var(--accent);
  }
  .steps .complete span { color: var(--ok); border-color: var(--ok-line); }
  h1 { margin: 0; font-size: clamp(19px, 4.5cqw, 23px); line-height: 1.35; }
  p { margin: 6px 0 16px; color: var(--muted); font-size: 13px; line-height: 1.65; }
  .goal, .location, .actions { gap: 10px; flex-wrap: wrap; }
  .goal, .location { margin-bottom: 10px; }
  .goal {
    padding: 8px 10px;
    border-radius: var(--radius);
    background: var(--panel-elev);
    border: 1px solid var(--line);
    font-size: 14px;
    font-weight: 600;
  }
  .goal .btn { padding-inline: 4px; }
  .expressions { display: block; margin-bottom: 8px; }
  .supply { margin-top: 18px; }
  .supply strong { font-size: 13px; }
  .supply p { font-size: 12px; margin-block: 4px 10px; }
  .supply strong span { color: var(--faint); font-weight: 400; margin-left: 5px; }
  .actions {
    margin-top: 20px;
    padding-top: 16px;
    border-top: 1px solid var(--line);
    color: var(--muted);
    font-size: 12px;
  }
  .actions span { flex: 1 1 140px; }
  .actions :global(.btn), .pick.primary { min-height: 38px; padding-inline: 18px; font-size: 14px; }
  .pick.primary { width: 100%; }
  @container (max-width: 385px) {
    .steps { font-size: 11px; margin-bottom: 16px; }
    .steps span { width: 18px; height: 18px; }
    .steps li { gap: 4px; }
    .steps li + li::before { margin-inline: 4px 0; }
    .goal { gap: 5px; }
    .goal :global(.flow-ref) { flex-basis: 70px; }
  }
  @media (max-height: 600px) {
    .start-wrap { padding-block: 10px; }
    .start { padding: 14px; }
    .steps { margin-bottom: 12px; }
    .actions { margin-top: 12px; padding-top: 10px; }
    .supply { margin-top: 10px; }
  }
  @media (max-height: 510px) {
    .start-wrap { padding-block: 6px; }
    .start { padding: 10px 14px; }
    .editing .steps, .editing .supply p { display: none; }
    h1 { font-size: 18px; }
    p { margin-block: 3px 8px; font-size: 12px; }
    .goal { padding-block: 4px; margin-bottom: 6px; }
    .supply { margin-top: 6px; display: flex; align-items: center; gap: 10px; flex-wrap: wrap; }
    .actions { margin-top: 8px; padding-top: 8px; }
  }
</style>
