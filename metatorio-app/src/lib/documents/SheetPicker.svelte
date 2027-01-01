<script lang="ts">
  import AssetIcon from "./AssetIcon.svelte";
  import { tick } from "svelte";
  import type { SheetChoice } from "$lib/runtime/game-bindings";
  let { choices, label, value, disabled, choose }: {
    choices: SheetChoice[];
    label: string;
    value: string;
    disabled: boolean;
    choose: (value: string) => void;
  } = $props();

  const uid = $props.id();
  const selected = $derived(choices.find(c => c.value === value));
  let open = $state(false);
  let query = $state("");
  let index = $state(0);
  let root = $state<HTMLDivElement>();
  let trigger = $state<HTMLButtonElement>();
  let search = $state<HTMLInputElement>();
  const matches = $derived.by(() => {
    const key = query.trim().toLocaleLowerCase();
    if (!key) return choices;
    return choices.filter(c => c.title.toLocaleLowerCase().includes(key) || c.value.toLocaleLowerCase().includes(key))
      .sort((a,b) => rank(a, key) - rank(b, key));
  });
  function rank(c: SheetChoice, key: string) {
    const title = c.title.toLocaleLowerCase();
    return title === key || c.value === key ? 0 : title.startsWith(key) ? 1 : 2;
  }
  async function reveal() {
    await tick();
    document.getElementById(uid + "-" + index)?.scrollIntoView({block:"nearest"});
  }
  async function toggle() {
    open = !open;
    if (!open) return;
    query = "";
    index = Math.max(0, choices.findIndex(c => c.value === value));
    await tick();
    search?.focus();
    void reveal();
  }
  function select(next: string) {
    open = false;
    trigger?.focus({preventScroll:true});
    if (next !== value) choose(next);
  }
  function key(event: KeyboardEvent) {
    if (event.isComposing) return;
    if (event.key === "Escape") {
      event.preventDefault();
      event.stopPropagation();
      open = false;
      trigger?.focus();
    } else if (event.key === "Enter" && matches[index]) {
      event.preventDefault();
      select(matches[index].value);
    } else if (event.key === "ArrowUp" || event.key === "ArrowDown") {
      event.preventDefault();
      index = Math.max(0, Math.min(matches.length-1,index + (event.key === "ArrowUp" ? -1 : 1)));
      void reveal();
    }
  }
</script>

{#if choices.length <= 16}
  {#if selected?.icon}<AssetIcon asset={selected.icon} />{/if}
  <select aria-label={label} {disabled} {value} onchange={e => choose(e.currentTarget.value)}>
    {#if !selected}<option value={value} disabled>选择{label}</option>{/if}
    {#each choices as choice (choice.value)}
      <option value={choice.value}>{choice.title}</option>
    {/each}
  </select>
{:else}
  <div class="picker" bind:this={root} onfocusout={event => {
    if (!root?.contains(event.relatedTarget as Node | null)) open = false;
  }}>
    <button type="button" class="btn pick" bind:this={trigger} {disabled}
      aria-label={label + " · " + (selected?.title ?? "请选择")} aria-haspopup="listbox" aria-expanded={open} onclick={toggle}>
      <span>{#if selected?.icon}<AssetIcon asset={selected.icon} />{/if}{selected?.title ?? "选择" + label}</span> <small>▾</small>
    </button>
    {#if open && !disabled}
      <div class="options">
        <input type="search" aria-label={"搜索" + label} role="combobox" aria-expanded="true"
          aria-controls={uid} aria-activedescendant={matches[index] ? uid + "-" + index : undefined}
          bind:this={search} placeholder="输入名称或编号" autocomplete="off"
          bind:value={query} oninput={() => { index = 0; void reveal(); }} onkeydown={key} />
        <div id={uid} role="listbox" aria-label={label} class="list">
          {#each matches as choice, i (choice.value)}
            <button type="button" role="option" aria-selected={choice.value === value}
              tabindex="-1" id={uid + "-" + i} class:active={i === index}
              onmousedown={e => e.preventDefault()} onclick={() => select(choice.value)}>
              <span>{#if choice.icon}<AssetIcon asset={choice.icon} />{/if}{choice.title}</span><small>{choice.value}</small>
            </button>
          {:else}
            <small>没有匹配项</small>
          {/each}
        </div>
      </div>
    {/if}
  </div>
{/if}

<style>
  .picker, select, input, .pick { width: 100%; min-width: 0; box-sizing: border-box; }
  .pick, .list button { display: flex; align-items: center; justify-content: space-between; gap: 6px; }
  .pick span { overflow: hidden; text-overflow: ellipsis; white-space: nowrap; }
  .options { padding: 5px; border: 1px solid var(--line-strong); border-radius: 6px; margin-top: 4px; background: var(--panel-elev); }
  .list { max-height: 205px; overflow: auto; overscroll-behavior: contain; padding-top: 4px; }
  .list button { color: var(--text); cursor: pointer; padding: 6px; border-radius: 4px; width: 100%; font-size: 13px; border: none; background: none; }
  .list button.active, .list button:hover { background: var(--line); }
  .list button[aria-selected="true"] { font-weight: 700; }
  small { color: var(--muted); }
</style>
