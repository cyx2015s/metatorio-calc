<script lang="ts">
  import { untrack } from "svelte";
  import type { PriceReport_Serialize } from "../../runtime/bindings";

  let { cursor, count, partial, additional, applied, running, load, cancel }: {
    cursor: NonNullable<PriceReport_Serialize["quote_window"]>;
    count: number;
    partial: boolean;
    additional: boolean;
    applied: string | null;
    running: boolean;
    load: (offset: number, limit: number | null, recipe: string | null) => Promise<void>;
    cancel: () => void;
  } = $props();

  let filter = $state(untrack(() => applied ?? ""));
  let jump = $state<number>();
  let confirm = $state(false);
  const dirty = $derived((filter || null) !== applied);
  const current = $derived(1 + Math.floor(cursor.offset / cursor.limit));
  const windows = $derived(Math.ceil(cursor.total / cursor.limit));
  const valid = $derived(jump != null && Number.isSafeInteger(jump) && jump > 0 && jump <= windows && jump !== current);

  function read(offset: number, limit: number | null = cursor.limit, recipe = applied) {
    if (running) return;
    confirm = false;
    jump = undefined;
    void load(offset, limit, recipe);
  }
</script>

<section aria-label={additional ? "新增候选报价窗口" : "候选配置定价窗口"}>
  <div class="row">
    <strong role="status">
      {applied ? "配方 ID 含「" + applied + "」" : additional ? "全部新增候选" : "全部配方配置"} ·
      {count ? cursor.offset + 1 : 0}–{cursor.offset + count} / {cursor.total} 项
    </strong>
    {#if running}
      <span role="status">正在读取，仍显示上一份结果。</span>
      <button class="btn" onclick={cancel}>中止读取</button>
    {/if}
  </div>
  <fieldset disabled={running}>
    <form onsubmit={e => { e.preventDefault(); if (dirty) read(0, cursor.limit, filter || null); }}>
      <label>跨窗口筛选
        <input type="search" aria-label="全局配方 ID 子串" placeholder="配方 ID，区分大小写"
          bind:value={filter} oninput={() => confirm = false} />
      </label>
      <button class="btn" disabled={!dirty}>应用筛选</button>
      {#if applied || filter}
        <button class="btn" type="button" onclick={() => {
          filter = "";
          if (applied) read(0, cursor.limit, null);
        }}>清除筛选</button>
      {/if}
    </form>
    {#if partial}
      <fieldset disabled={dirty}>
        <button class="btn" disabled={!cursor.offset} onclick={() => read(Math.max(0, cursor.offset - cursor.limit))}>上一窗口</button>
        <form onsubmit={e => { e.preventDefault(); if (valid) read((jump! - 1) * cursor.limit); }}>
          <label>第 {current} / {windows} 窗
            <input type="number" aria-label="跳转窗口编号" min="1" max={windows} step="1"
              placeholder="编号" bind:value={jump} />
          </label>
          <button class="btn" disabled={!valid}>跳转</button>
        </form>
        <button class="btn" disabled={current >= windows} onclick={() => read(cursor.offset + cursor.limit)}>下一窗口</button>
        <button class="btn" aria-expanded={confirm} onclick={() => confirm = !confirm}>读取全部 {cursor.total} 项</button>
      </fieldset>
      {#if confirm}
        <div class="row caution" role="group" aria-label="确认完整读取">
          <span>将一次读取{applied ? "筛选命中的" : "全部"} {cursor.total} 项{additional ? "报价" : "配置"}及净流明细。传输和排序可能占用大量内存，界面可能暂时无响应。</span>
          <button class="btn" onclick={() => read(0, null)}>确认读取全部</button>
          <button class="btn" onclick={() => confirm = false}>暂不读取</button>
        </div>
      {/if}
    {/if}
  </fieldset>
  {#if !additional}
    <p>每项对应一种配方配置。编号只在本次查询内有效。求解用量按等效满载台数计。同效配置可能共用求解变量，用量按本次最优解分配。{#if partial || applied}换窗或筛选不会重算，已采用的配置可能在显示范围之外。{/if}</p>
  {/if}
  {#if partial}
    <p>按候选生成顺序分窗，同一配方可跨窗。下方配方搜索、排序、计数、代表和比较仅限本窗。</p>
  {:else if count}
    <p>{applied ? "已读取全部匹配配置。" : "已读取全部配置。"}下方可在这些配置中搜索、排序和比较。</p>
  {/if}
</section>

<style>
  section { display: grid; gap: 8px; margin: 12px 0; padding: 10px; border: 1px solid var(--line-strong); border-radius: 7px; background: var(--panel-elev); font-size: 12px; overflow-wrap: anywhere; }
  .row, fieldset, form, label { display: flex; align-items: center; gap: 6px; flex-wrap: wrap; min-width: 0; }
  fieldset { border: 0; margin: 0; padding: 0; }
  fieldset > fieldset { margin-left: auto; }
  strong { color: var(--accent); margin-right: auto; }
  input { max-width: 100%; min-width: 0; padding: 5px 7px; background: var(--input-bg); border: 1px solid var(--line-strong); border-radius: var(--radius-sm); }
  input[type=number] { width: 6em; }
  .btn { font-size: inherit; padding: 5px 8px; }
  .caution { color: var(--warn); }
  p { margin: 0; color: var(--muted); }
</style>
