<script lang="ts">
  import {tick} from "svelte";
  import type { Choice } from "./plan";
  import Icon from "$lib/ui/Icon.svelte";

  let {title,choices,value,select}: {
    title:string; choices:Choice[]; value:string; select:(id:string)=>void;
  }=$props();
  let open=$state(false);
  let root: HTMLDivElement;
  let trigger: HTMLButtonElement;
  let search=$state<HTMLInputElement>();
  let query=$state("");
  let cursor=$state(0);
  const current=$derived(choices.find(o => o.value===value));
  const results=$derived.by(()=>{
    const words=query.trim().toLowerCase().split(/\s+/);
    return !query.trim() ? choices : choices.filter(o=>{
      const text=[o.name, o.value,o.detail,o.icon].join(" ").toLowerCase();
      return words.every(w=>text.includes(w));
    });
  });
  // A windowed list keeps a galaxy or a full mod pack searchable without
  // requesting thousands of icons on the first click.
  let limit=$state(40);
  const visible=$derived(results.slice(0,limit));
  function pick(item:Choice){
    open=false;
    select(item.value);
    trigger?.focus();
  }
  async function toggle(){
    query=""; cursor=0; limit=40; open=!open;
    await tick();
    if(open) search?.focus();
  }
  function keys(e:KeyboardEvent){
    if(e.key==="Escape"){
      e.preventDefault(); e.stopPropagation(); open=false; trigger.focus(); return;
    }
    if(e.key==="Enter"){
      e.preventDefault(); if(results[cursor])pick(results[cursor]);return;
    }
    if(e.key==="ArrowUp"||e.key==="ArrowDown"){
      e.preventDefault();
      cursor=Math.max(0,Math.min(results.length-1,cursor+(e.key==="ArrowUp"?-1:1)));
      if(cursor>=limit) limit+=40;
      void tick().then(()=>root?.querySelector("[aria-selected=true]")?.scrollIntoView({block:"nearest"}));
    }
  }
</script>

<svelte:window onpointerdown={e=>{if(open && !root.contains(e.target as Node))open=false;}} />
<div class="picker" bind:this={root} onfocusout={e=>{if(e.relatedTarget && !root.contains(e.relatedTarget as Node))open=false;}}>
  <button class="current" type="button" bind:this={trigger} aria-label={title} aria-expanded={open} aria-haspopup="listbox" onclick={toggle}>
    {#if current?.icon}<Icon type={current.kind ?? "item"} name={current.icon} size={21}/>{/if}
    <span>{current?.name ?? (value || "请选择")}</span><i>⌄</i>
  </button>
  {#if open}
    <div class="sheet">
      <input aria-label={"搜索" + title} type="search" placeholder={"搜索" + title + "…"} bind:this={search} bind:value={query}
        oninput={()=>{cursor=0;limit=40;}} onkeydown={keys} />
      <div role="listbox" aria-label={title} class="options"
        onscroll={e=>{const n=e.currentTarget;if(n.scrollTop+n.clientHeight>=n.scrollHeight-24)limit+=40;}}>
        {#each visible as o,i (o.value)}
          <button role="option" type="button" aria-selected={cursor===i} onclick={()=>pick(o)} title={o.value}>
            {#if o.icon}<Icon type={o.kind ?? "item"} name={o.icon} size={22}/>{/if}
            <span>{o.name}{#if o.detail}<small>{o.detail}</small>{/if}</span>
            {#if o.value===value}<i>✓</i>{/if}
          </button>
        {:else}
          <small>没有匹配项</small>
        {/each}
      </div>
    </div>
  {/if}
</div>

<style>
  .picker{display:grid;min-width:0;gap:4px;position:relative;}
  button{display:flex;align-items:center;gap:7px;text-align:left;font:inherit;width:100%;min-width:0;}
  .current{padding:4px 7px;min-height:32px;border:1px solid var(--line);border-radius:6px;background:var(--input-bg);color:var(--text);}
  button:hover, .current[aria-expanded=true]{border-color:var(--accent-line);cursor:pointer;}
  span{min-width:0;overflow:hidden;text-overflow:ellipsis;white-space:nowrap;}
  i{color:var(--accent);font-style:normal;margin-left:auto;}
  .sheet{position:relative;display:grid;gap:4px;min-width:0;grid-column:1/-1;border:1px solid var(--accent-line);padding:6px;background:var(--panel-elev);border-radius:7px;}
  .sheet input{width:100%;min-width:0;}
  .options{max-height:min(210px,30vh);overflow:auto;overscroll-behavior:contain;}
  .options button{border:none;color:var(--text);padding:5px;background:transparent;border-radius:4px;}
  .options button:hover,.options button[aria-selected=true]{background:var(--accent-dim);}
  small{display:block;color:var(--muted);font-size:11px;}
</style>
