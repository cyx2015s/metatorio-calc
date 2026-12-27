<script lang="ts">
  import { tick, untrack } from "svelte";
  import { isEnergyFlow } from "../../dual-var";
  import type { Localize } from "../../display-labels";
  import type { PriceReport_Serialize as Report, RecipeStatus, RecipePrice_Serialize as Recipe } from "../../runtime/bindings";
  import Icon from "../Icon.svelte";
  import { bestRows, budgetText, explanation, fmt, modulesLabel, percent, place, qualityName, recipeGroup, resourceLabel, signed, states } from "./analysis";

  let { result, name, partial = false, reveal }: {
    result: Report; name: Localize; partial?: boolean; reveal?: (id: number) => void;
  } = $props();

  const pageSize = 50;
  const statuses = Object.keys(states) as RecipeStatus[];
  let view = $state<"best" | "all" | "prices">("best");
  let status = $state<RecipeStatus | "">("");
  let sort = $state<"loss" | "rc" | "improvement" | "amount" | "name">(untrack(() => result.quotes ? "improvement" : "loss"));
  let search = $state("");
  let page = $state(0);
  let activeId = $state<number>();
  let list = $state<HTMLDivElement>();
  const priceView = $derived(view === "prices");
  const amountLabel = $derived(result.quote_window ? "求解用量" : "活动量");
  const best = $derived(bestRows(result.recipes));
  let group = $state<string>();
  const groups = $derived.by(() => {
    const map = new Map<string, Recipe[]>();
    for (const row of result.recipes) {
      const key = recipeGroup(row);
      const entries = map.get(key);
      if (entries) entries.push(row);
      else map.set(key, [row]);
    }
    return map;
  });
  const rows = $derived(view === "best" ? best : group ? groups.get(group) ?? [] : result.recipes);
  const counts = $derived.by(() => {
    const all = { used: 0, marginal: 0, loss: 0, unpriced: 0, numerical: 0, opportunity: 0, "missing-price": 0 };
    for (const row of rows) all[row.status]++;
    return all;
  });
  const needle = $derived(search.trim().toLowerCase());
  const queryRows = $derived(rows.map(row => {
    const label = place(row.location, name) + qualityName("recipe", row.recipe, name);
    const machine = qualityName("machine", row.machine, name);
    const key = [label, machine, row.recipe.id, row.machine.id, "#" + row.id].join(" ").toLowerCase();
    return { label, machine, key, row };
  }));
  const recipes = $derived(queryRows.filter(({row, key}) => (!status || row.status === status) && key.includes(needle))
    .sort((a,b) => {
      const rank = (row: Recipe) => sort === "improvement" ? -(row.reduced_cost ?? Infinity)
        : (sort === "loss" ? row.loss : sort === "amount" ? row.amount : row.reduced_cost) ?? -Infinity;
      return (sort === "name" ? 0 : rank(b.row) - rank(a.row))
        || a.label.localeCompare(b.label, "zh-CN") || a.row.id - b.row.id;
    }));
  const prices = $derived(result.prices.map(row => ({
    ...row, label: resourceLabel(row.resource, name),
  })).filter(row => (row.label + JSON.stringify(row.resource)).toLowerCase().includes(needle))
    .sort((a,b) => Math.abs(b.price ?? 0) - Math.abs(a.price ?? 0)));
  const total = $derived(priceView ? prices.length : recipes.length);
  const start = $derived(pageSize * page);
  const visible = $derived(recipes.slice(start,start+pageSize));
  const active = $derived(visible.find(r => r.row.id === activeId) ?? visible[0]);
  function reset() { page = 0; activeId = undefined; }
  $effect.pre(() => {
    // Keep the chosen local search, sort and status on the next window.
    // A group or page number from the old set may no longer exist.
    if (!result.quote_window) return;
    group = undefined;
    reset();
  });
  function filter(s: RecipeStatus | "") { status = s; reset(); }
  function selectView(next: typeof view) {
    if (view === next && !group) return;
    group = undefined;
    view = next;
    search = "";
    filter("");
  }
  async function compare(row: Recipe) {
    selectView("all");
    filter("");
    search = "";
    group = recipeGroup(row);
    activeId = row.id;
    // The representative can be last in the newly sorted group. Keep it
    // selected and transfer keyboard focus from the disappearing button.
    const index = recipes.findIndex(entry => entry.row.id === row.id);
    if (index < 0) return;
    page = Math.floor(index / pageSize);
    await tick();
    const button = list?.querySelector<HTMLButtonElement>("button[aria-pressed=true]");
    button?.focus({ preventScroll: true });
    button?.scrollIntoView({ block: "center", inline: "nearest" });
  }
</script>

<section class="toolbar">
  <nav aria-label="定价范围">
    <button aria-pressed={view === "best"} onclick={() => selectView("best")}>{partial ? "本窗代表" : "每配方最优"} {best.length}</button>
    <button aria-pressed={view === "all"} onclick={() => selectView("all")}>{partial ? "本窗配置" : "全部配置"} {result.recipes.length}</button>
    <button aria-pressed={priceView} onclick={() => selectView("prices")}>影子价格 {result.prices.length}</button>
  </nav>
  <input type="search" placeholder={priceView ? "流名称或 ID" : partial ? "本窗配方、机器或 ID" : "配方、机器或 ID"}
    aria-label={partial && !priceView ? "搜索本窗定价结果" : "搜索定价结果"} bind:value={search} oninput={reset} />
  {#if !priceView}
    <select aria-label="配方排序" bind:value={sort} onchange={reset}>
      <option value="loss">亏模度 ↓</option>
      <option value="rc">检验数 ↓</option>
      {#if result.quotes}
        <option value="improvement">检验数 ↑</option>
      {:else}
        <option value="amount">{amountLabel} ↓</option>
      {/if}
      <option value="name">名称 ↑</option>
    </select>
  {/if}
</section>

{#if !priceView}
  <div class="filters">
    {#if group}
      <button class="scope" title={partial ? "返回本窗配方" : "返回所有配方"} onclick={() => selectView("all")}>
        {rows[0]?.recipe.id} ×
      </button>
    {/if}
    <button aria-pressed={!status} onclick={() => filter("")}>全部 {rows.length}</button>
    {#each statuses as s}
      {#if counts[s] || status === s || s === "loss" || s === "unpriced" || s === "marginal" || (s === "used" && !result.quotes)}
        <button aria-pressed={status === s} onclick={() => filter(status === s ? "" : s)}>
          {partial && s === "used" ? "本窗已采用" : states[s]} <b>{counts[s]}</b>
        </button>
      {/if}
    {/each}
  </div>
{/if}

<!-- A new window starts with a new active row. Reset both scroll panes
     without destroying the local filter and sort controls. -->
{#key result}
<div class="layout">
  <div class="data">
    <div class="scroll" bind:this={list}>
      {#if priceView}
        <div class="price heading"><span>平衡流 · 按价格绝对值降序</span><span>影子价格 / 单位</span></div>
        {#each prices.slice(start,start+pageSize) as p}
          <div class="price">
            <span>{p.label} · {isEnergyFlow(p.resource.flow) ? "W" : "/s"}</span>
            <span title={String(p.price)}>{fmt(p.price)}</span>
          </div>
        {/each}
      {:else}
        <div class="recipe heading"><span>配方 / 机器</span><span>{result.quotes ? "缺价流" : amountLabel}</span><span>检验数</span><span>亏模度</span></div>
        {#each visible as {label, machine, row}}
          <button class="recipe" aria-pressed={active?.row.id === row.id} onclick={() => activeId = row.id}>
            <span class="recipe-label">
              <Icon type="recipe" name={row.recipe.id} size={26} />
              <span class="truncate" title={label + " · " + row.recipe.id}>
                {label}<small>{machine} · #{row.id}</small>
              </span>
            </span>
            <span>{result.quotes ? row.terms.filter(t => t.missing).length : fmt(row.amount)}</span>
            <span title={String(row.reduced_cost)}>{fmt(row.reduced_cost)}</span>
            <span class:loss={row.status === "loss"} class:used={row.status === "used" || row.status === "opportunity"}>
              {percent(row.loss)}<small>{states[row.status]}</small>
            </span>
          </button>
        {/each}
      {/if}
      {#if !total}
        <p>{!priceView && !result.quote_window && result.recipes.length === 0 ? result.quotes ? "没有尚未启用的可达配方配置。" : "模型中没有配方配置。请检查已启用的机制或尝试枚举候选。" : "没有匹配的结果。"}</p>
      {/if}
    </div>
    <div class="pager">
      <span>{total ? start+1 : 0}–{Math.min(total, start+pageSize)} / {total}</span>
      <button class="btn" disabled={!page} onclick={() => page--}>上一页</button>
      <button class="btn" disabled={start+pageSize >= total} onclick={() => page++}>下一页</button>
    </div>
  </div>

  {#if priceView}
    <article>
      <h3>目标的边际成本</h3>
      <p>在当前解附近，目标右端增加 1 单位时总成本的局部变化。多个目标表达式可以共同影响同一个流的价格。严格消耗时，副产物可能有负价格。</p>
      {#each result.target_prices as target}
        <div class="price">
          <span>
            {target.terms.map(t => (t.coefficient === 1 ? "" : fmt(t.coefficient) + " × ") + resourceLabel(t.resource, name)).join(" + ")}
            = {fmt(target.constant)}
          </span>
          <span>{fmt(target.price)}</span>
        </div>
      {:else}
        <p>没有单独的目标约束行。</p>
      {/each}
      {#if result.budgets.length}
        <h3 class="budget-heading">预算的边际成本</h3>
        <p>上下限分别增加一单位对最优成本的局部影响。提高上限通常会降低成本。</p>
        {#each result.budgets as b}
          <div class="price">
            <span>{budgetText(b.budget, name)}
              <small>实际 {fmt(b.usage.value)}{b.usage.tight ? " · 紧约束" : ""} · 超限 {fmt(b.usage.excess)} · 罚值 {fmt(b.usage.charge)}</small>
            </span>
            <span>
              {#if b.min_price != null}<div>下限 {fmt(b.min_price)}</div>{/if}
              {#if b.max_price != null}<div>上限 {fmt(b.max_price)}</div>{/if}
            </span>
          </div>
        {/each}
      {/if}
    </article>
  {:else if active}
    {@const row = active.row}
    {@const variants = groups.get(recipeGroup(row))?.length ?? 0}
    <article>
      <div class="title">
        <Icon type="recipe" name={row.recipe.id} size={32}/>
        <div>
          <h3>{active.label}</h3>
          <small>{row.recipe.id} · #{row.id}</small>
        </div>
        {#if reveal}<button class="btn" onclick={() => reveal?.(row.id)}>定位机制</button>{/if}
      </div>
      <p>
        {active.machine} · {modulesLabel(row.modules, name) || "无插件或插件塔"}
        {#if row.fuel} · 燃料 {row.fuel.kind === "item" ? qualityName("item", row.fuel.item, name) : name("fluid", row.fuel.fluid)}{/if}
      </p>
      {#if !group && variants > 1}
        <button class="btn" onclick={() => compare(row)}>{partial ? "比较本窗同配方的" : "比较同配方的"} {variants} 项配置</button>
      {/if}
      <div class="value">
        <div><small>亏模度 · {states[row.status]}</small><strong class:loss={row.status === "loss"}>{percent(row.loss)}</strong></div>
        <div><small>检验数</small><strong>{fmt(row.reduced_cost)}</strong></div>
        <div><small>计价负担</small><strong>{fmt(row.status === "missing-price" ? null : row.burden)}</strong></div>
      </div>
      <p>{result.quotes && row.status === "loss"
        ? "按当前影子价，这一候选配置的计价负担高于收益。其他新配置一起加入后价格可能改变。"
        : explanation[row.status]}</p>
      <div class="sum">
        <div>直接成本 <strong>{fmt(row.cost)}</strong></div>
        <div>{row.status === "missing-price" ? "已知投入" : "投入价值"} <strong>{fmt(row.inputs)}</strong></div>
        <div>{row.status === "missing-price" ? "已知产出" : "产出价值"} <strong>{fmt(row.outputs)}</strong></div>
        <div>预算影响 <strong>{fmt(row.budget_cost)}</strong></div>
      </div>
      <div class="terms heading"><span>单位活动</span><span>净流量</span><span>影子价格</span><span>流量 × 价格</span></div>
      {#each row.terms as t}
        <div class="terms">
          <span>{resourceLabel(t.resource, name)} <small>{isEnergyFlow(t.resource.flow) ? "W" : "/s"}</small></span>
          <span title={String(t.amount)}>{signed(t.amount!)}</span>
          <span class:loss={t.missing} title={t.price == null ? "无对应的定价行" : String(t.price)}>{t.missing ? "缺价" : fmt(t.price)}</span>
          <span>{t.price == null ? "—" : signed(t.amount! * t.price)}</span>
        </div>
      {/each}
    </article>
  {/if}
</div>
{/key}

<details class="notes">
  <summary>计算口径与数值检查 · 总成本 {fmt(result.cost)} · 对偶目标 {fmt(result.dual_cost)}</summary>
  <p>检验数 = 直接成本 + 投入价值 − 产出价值 + 预算影响。亏模度 = 检验数 ÷ 计价负担。负担只累加成本项，含消纳负价副产物的代价。用掉负价流会产生收益。缺少定价行的流以横线显示。</p>
  <p>{partial ? "“本窗代表”只在当前窗口内" : "“每配方最优”"}按地点、配方和品质分组，优先展示采用量最大的已用配置，其余取最低可比亏模度。零或近零收益的未用配置单列。检验数按一单位活动计，不同机器的处理速度可能不同。</p>
  <p>价格取自本次最优解，退化时可能不唯一。亏模度不代表可直接节省的成本比例。最大检验数负偏差 {fmt(result.max_dual_violation)}，最大互补误差 {fmt(result.max_complementarity)}。</p>
</details>

<style>
  .toolbar, nav, .filters, .pager, .recipe-label, .title {
    display: flex; align-items: center; gap: 8px;
  }
  .toolbar, .filters, nav { flex-wrap: wrap; }
  nav { margin-right: auto; gap: 4px; }
  nav button, .filters button { padding: 7px 10px; background: transparent; color: var(--muted); border: 1px solid transparent; border-radius: 5px; }
  .filters { margin: 10px 0; gap: 5px; }
  .filters button { font-size: 12px; border-color: var(--line); padding: 4px 9px; }
  .filters .scope { color: var(--accent); overflow-wrap: anywhere; }
  .filters b { margin-left: 4px; font-family: var(--mono); }
  nav button:hover, .filters button:hover, .recipe:hover { background: var(--card-hover); color: var(--text); }
  button[aria-pressed=true] { background: var(--accent-dim); color: var(--accent); }
  .filters button[aria-pressed=true] { border-color: var(--accent-line); }
  .layout { display: grid; grid-template-columns: minmax(0, 1.11fr) minmax(0,1fr); gap: 14px; margin: 12px 0; }
  .data, article { border: 1px solid var(--line); border-radius: 7px; min-width: 0; }
  .data { display: flex; flex-direction: column; }
  .scroll { height: clamp(280px, 48vh, 460px); overflow: auto; }
  .price, .terms, .recipe {
    width: 100%; display: grid; grid-template-columns: minmax(0,1fr) repeat(3, 17%); align-items: center;
    gap: 6px; text-align: right; font-variant-numeric: tabular-nums; font-size: 12px; overflow-wrap: anywhere;
    background: transparent; padding: 8px; border: 0; border-bottom: 1px solid var(--line);
  }
  .recipe { min-width: 428px; }
  .price { grid-template-columns: 1fr 115px; }
  .terms { grid-template-columns: minmax(0,1fr) repeat(3, 20%); padding: 7px 2px; }
  .terms small { display: inline; }
  .price > :first-child, .terms > :first-child, .recipe > :first-child { text-align: left; }
  .heading { color: var(--muted); background: var(--panel-elev); }
  .scroll .heading { position: sticky; top: 0; z-index: 1; }
  .truncate, .truncate small { overflow: hidden; text-overflow: ellipsis; white-space: nowrap; }
  .truncate { font-size: 13px; }
  .loss { color: var(--warn); }
  .used { color: var(--ok); }
  .pager { margin-top: auto; border-top: 1px solid var(--line); font-size: 12px; color: var(--muted); padding: 6px 10px; }
  .pager span { margin-right: auto; }
  article { padding: 12px 14px; max-height: calc(clamp(280px, 48vh, 460px) + 46px); overflow: auto; overflow-wrap: anywhere; }
  .budget-heading { margin-top: 16px; }
  h3 { margin: 0; font-weight: 600; font-size: 15px; }
  .title button { white-space: nowrap; margin-left: auto; }
  small { font-size: 11px; color: var(--muted); display: block; }
  .value, .sum { display: grid; gap: 8px; margin: 9px 0; }
  .value { grid-template-columns: repeat(3,minmax(0,1fr)); border-radius: 6px; padding: 10px; background: var(--bg); }
  .value strong { font-size: 16px; display: block; margin-top: 5px; font-family: var(--mono); }
  .sum { grid-template-columns: 1fr 1fr; padding: 6px 0; color: var(--muted); gap: 6px 16px; font-size: 12px; }
  .sum strong { font-weight: 500; float: right; color: var(--text); font-family: var(--mono); }
  p { margin: 6px 0; font-size: 12px; line-height: 1.65; color: var(--muted); }
  .scroll p { padding: 12px; }
  .notes { font-size: 12px; }
  @media (max-width: 890px) {
    .layout { grid-template-columns: 100%; }
    .scroll { max-height: 245px; }
    article { max-height: none; }
  }
</style>
