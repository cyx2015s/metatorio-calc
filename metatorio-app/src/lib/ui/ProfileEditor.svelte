<script lang="ts">
  import { untrack } from "svelte";
  import { runtime } from "$lib/runtime/store.svelte.ts";
  import { previewProfile } from "$lib/runtime/client";
  import type { ProfileOption, ProfilePreview } from "$lib/runtime/bindings";

  let { initial, input, close }: {
    initial: ProfilePreview;
    input: string;
    close: (published: boolean) => void;
  } = $props();

  // Keep one immutable input. Every response replaces the entire preview.
  // No local mutation of rules, effects, or the currently bound project.
  let view = $state.raw(untrack(() => initial));
  let active = $state("");
  let query = $state("");
  let changedOnly = $state(false);
  let operation = $state<"preview" | "install" | undefined>();
  let error = $state("");
  let failedPreview = $state("");
  const changed = (item: ProfileOption) => item.field.value !== item.captured;
  const count = $derived(view.fields.filter(changed).length);
  const visible = $derived.by(() => {
    const term = query.trim().toLowerCase();
    return view.fields.filter(({ field, captured, help, details }) => {
      if (changedOnly && field.value === captured) return false;
      if (!term) return true;
      const terms = [field.id, field.label, help, ...Object.values(details),
        ...(field.kind.choice?.options.flatMap(o => [o.label, o.value]) ?? [])];
      return terms.some(token => token?.toLowerCase().includes(term));
    });
  });
  const current = $derived(visible.find(o => o.field.id === active) ?? visible[0]);
  function label(item: ProfileOption, value: string) {
    return item.field.kind.choice?.options.find(o => o.value === value)?.label ?? value;
  }

  async function select(id?: string, value?: string) {
    if (operation) return;
    error = "";
    failedPreview = "";
    operation = "preview";
    // Provide the complete form in one change set. Omitted edits otherwise
    // default to the original capture or the values of a reopened profile.
    const changes = view.fields.map(({ field, captured }) => ({
      id: field.id,
      value: id === undefined ? captured : (id === field.id && value !== undefined ? value : field.value),
    }));
    try {
      view = await previewProfile(view.base_context, input, changes);
      if (id === undefined) changedOnly = false;
    } catch (e) {
      // The old preview is still visible. Never silently publish it after a
      // newer edit failed, even if that older selection was valid.
      failedPreview = String(e);
    } finally {
      operation = undefined;
    }
  }

  async function publish() {
    if (operation || failedPreview || !view.rules || runtime.contextBusy) return;
    operation = "install";
    error = "";
    try {
      await runtime.addProfile(view.base_context, view.rules);
      close(true);
    } catch (e) {
      error = String(e);
    } finally {
      operation = undefined;
    }
  }
</script>

<div class="scope">
  <div>
    <strong>{Object.values(view.providers).join(" · ")}</strong>
    <div class="muted">{view.save} / {view.force} · {view.revision}</div>
  </div>
  <span class="chip">已改选 {count} / {view.fields.length}</span>
</div>
<div class="tools">
  <input type="search" aria-label="搜索规则" placeholder="搜索升级、选项、配方或设备" bind:value={query} />
  <label><input type="checkbox" bind:checked={changedOnly} /> 仅看改选</label>
  <button class="btn ghost" disabled={!!operation || !count} onclick={() => select()}>恢复全部采集值</button>
</div>
<div class="grid" aria-busy={!!operation}>
  <div class="list">
    {#each visible as item (item.field.id)}
      <button class:active={current === item} aria-pressed={current === item}
        title={item.field.id} onclick={() => active = item.field.id}>
        <span>{item.field.label}</span>
        <small class:changed={changed(item)}>{label(item, item.field.value)}{changed(item) ? " · 已改选" : ""}</small>
      </button>
    {:else}
      <p class="muted">没有匹配的规则</p>
    {/each}
  </div>
  <div class="options">
    {#if current}
      {@const item = current}
      {#key item.field.id}
        <strong>{item.field.label}</strong>
        <div class="muted">{item.help}</div>
        {#each item.field.kind.choice?.options ?? [] as choice (choice.value)}
          {@const selected = item.field.value === choice.value}
          <div class="choice" class:selected>
            <button aria-pressed={selected} disabled={!!operation || selected}
              onclick={() => select(item.field.id, choice.value)}>
              <span class="radio" aria-hidden="true"></span>
              <b>{choice.label}</b>
              {#if choice.value === item.captured}<small>采集值</small>{/if}
            </button>
            {#if Object.hasOwn(item.details, choice.value) && item.details[choice.value]}
              <div class="detail">{item.details[choice.value]}</div>
            {/if}
          </div>
        {/each}
      {/key}
    {/if}
  </div>
</div>
<div class="feedback" aria-live="polite">
  {#if failedPreview}
    <div class="warning" role="alert">改选失败。当前显示上次预览。可以重新选择或保留上次预览。{failedPreview}</div>
    <button class="btn ghost" onclick={() => failedPreview = ""}>保留上次预览</button>
  {/if}
  {#if error}<div class="warning" role="alert">{error}</div>{/if}
  {#each view.blocked as problem}<div class="warning" role="alert">{problem}</div>{/each}
  {#each view.notes as note}<div>{note}</div>{/each}
</div>
<footer>
  <span class="muted">{operation === "install" ? "正在校验原型并生成独立副本…" : operation ? "正在预览…" : "新副本保留原始数据和当前项目绑定。"}</span>
  <button class="btn ghost" disabled={!!operation} onclick={() => close(false)}>返回</button>
  <button class="btn primary" disabled={!!operation || !!failedPreview || !view.rules || runtime.contextBusy} onclick={publish}>生成规则副本</button>
</footer>

<style>
  .scope, .tools, footer, .choice button { display:flex; align-items:center; gap:10px; }
  .scope {justify-content:space-between; overflow-wrap:anywhere}
  .scope strong, .options strong {font-size:14px}
  .muted, small, .feedback {color:var(--muted);font-size:11px;line-height:1.55}
  .tools {flex-wrap:wrap}
  .tools input[type=search] {flex:1 1 190px;min-width:0}
  label {display:flex;gap:4px;align-items:center;font-size:12px}
  .grid {display:grid; grid-template-columns:minmax(155px,32%) 1fr; height:min(440px,50vh); min-height:100px;
    border:1px solid var(--line); border-radius:var(--radius); overflow:hidden; background:var(--panel-elev)}
  .list, .options, .feedback {overflow:auto;overflow-wrap:anywhere;scrollbar-gutter:stable}
  .list {padding:6px; border-right:1px solid var(--line)}
  .list button, .choice button {width:100%;text-align:left;cursor:pointer;color:var(--text);background:transparent;
    padding:8px 10px;border:none;font-size:12px;white-space:normal;overflow-wrap:anywhere}
  .list button {display:grid;gap:3px;border-radius:5px}
  .list button:hover, .choice button:not(:disabled):hover {background:var(--panel)}
  .list .active, .choice.selected {background:var(--accent-dim); box-shadow:inset 2px 0 var(--accent)}
  .changed, .choice small {color:var(--accent)}
  .options {padding:14px}
  .choice {margin-top:10px;border:1px solid var(--line);border-radius:5px}
  .choice.selected {border-color:var(--accent-line)}
  .choice button:disabled {opacity:1;cursor:default}
  .radio {width:10px;height:10px;border:1px solid var(--muted);border-radius:50%;flex:none}
  .selected .radio {border-color:var(--accent);background:var(--accent)}
  .choice small {margin-left:auto}
  .detail {padding:0 12px 10px 30px;white-space:pre-line;user-select:text;font-size:11px;line-height:1.6}
  .feedback {max-height:110px;user-select:text}
  .feedback:empty {display:none}
  .warning {color:var(--warn)}
  footer {border-top:1px solid var(--line);padding-top:12px}
  footer span {flex:1}
  @media(max-width:600px) {
    .grid {grid-template-columns:1fr;grid-template-rows:30% 1fr}
    .list {border-right:0;border-bottom:1px solid var(--line)}
    footer {flex-wrap:wrap}
  }
</style>
