<script lang="ts">
  import type { Parcel, Liquid } from "$lib/runtime/space-exploration-bindings";
  import {localize,parcel,type Editor,type Choice} from "./plan";
  import Picker from "./Picker.svelte";
  let {editor,cargo=$bindable(),liquids=$bindable(),title,qualities,limit,allowBanned=false}:{
    editor: Editor; cargo: Parcel[]; liquids?: Liquid[]; title:string; qualities:string[];
    limit?:number;allowBanned?:boolean;
  }=$props();

  const items=$derived.by(()=>{
    const choices:Choice[]=[];
    for(const [value,size] of Object.entries(editor.stacks)){
      if(!allowBanned && editor.equipment.banned.includes(value))continue;
      choices.push({value,name:localize("item",value),icon:value,detail:size+" / 格"});
    }
    return choices;
  });
  const fluids=$derived(Object.entries(editor.fluids).map(([value,temp])=>({
    value, name:localize("fluid",value),icon:value,kind:"fluid",detail:String(temp)+" ℃",
  })));
  const used=$derived(cargo.reduce((total,p)=>total+Math.ceil(p.count/(editor.stacks[p.item.id]||1)),0));
  function addItem() {
    const first = items.find(i=>!cargo.some(p=>p.item.id===i.value));
    if(first)cargo.push(parcel(editor,first.value));
  }
  function addLiquid(){
    const f = fluids.find(o=>!liquids?.some(l=>l.name===o.value)) ?? fluids[0];
    if(f) liquids?.push({name:f.value,temperature:editor.fluids[f.value],amount:1000});
  }
</script>
<section class="load">
  <div class="caption">
    <strong>{title}</strong>
    <span class:over={limit!=null && used>limit}>{used}{limit==null ? "" : " / " + limit} 格</span>
    <button class="minor" type="button" disabled={!items.length} onclick={addItem}>＋ 物品</button>
    {#if liquids}<button class="minor" type="button" disabled={!fluids.length} onclick={addLiquid}>＋ 流体</button>{/if}
  </div>
  {#each cargo as p,i (p)}
    <div class="entry" class:graded={qualities.length>1}>
      <Picker title={title+"物品 "+(i+1)} choices={items} value={p.item.id} select={id=>{
        p.item.id=id;
        p.count=editor.stacks[id]||1;
      }}/>
      {#if qualities.length>1}
        <select aria-label={title+"品质 "+(i+1)} bind:value={p.item.quality}>
          {#each qualities as q}<option value={q}>{localize("quality",q)}</option>{/each}
        </select>
      {/if}
      <label class="measure">
        <input aria-label={title+"数量 "+(i+1)} type="number" min="1" step="1" bind:value={p.count}/>
        <span>件</span>
      </label>
      <button type="button" class="remove" title="卸下物品" aria-label={"卸下"+localize("item",p.item.id)} onclick={()=>cargo.splice(i,1)}>×</button>
    </div>
  {/each}
  {#each liquids??[] as l,i (l)}
    <div class="entry graded">
      <Picker title={title+"流体 "+(i+1)} choices={fluids} value={l.name}
        select={name=>{l.name=name;l.temperature=editor.fluids[name];}}/>
      <label class="measure">
        <input aria-label={title+"流体温度 "+(i+1)} type="number" step="any" bind:value={l.temperature}/><span>℃</span>
      </label>
      <input aria-label={title+"流体数量 "+(i+1)} type="number" min="0" step="any" bind:value={l.amount}/>
      <button type="button" class="remove" title="卸下流体" aria-label={"卸下"+localize("fluid",l.name)} onclick={()=>liquids?.splice(i,1)}>×</button>
    </div>
  {/each}
  {#if !cargo.length && !liquids?.length}<small>空载</small>{/if}
</section>

<style>
  .load{display:grid;gap:6px;min-width:0;padding-block:8px;border-top:1px solid var(--line);}
  .caption{display:flex;align-items:center;gap:8px;flex-wrap:wrap;}
  .caption strong{font-size:13px;}
  .caption span,small{font:12px var(--mono);color:var(--faint);margin-right:auto;}
  .caption span.over{color:var(--danger);}
  .entry{display:grid;grid-template-columns:minmax(0,1fr) minmax(76px,100px) 24px;gap:6px;align-items:start;min-width:0;}
  .entry.graded{grid-template-columns:minmax(0,1fr) minmax(59px,80px) minmax(74px,90px) 24px;}
  .entry select,.entry input{min-width:0;width:100%;}
  .measure{position:relative;}
  .measure input{padding-right:21px;}
  .measure span{color:var(--faint);font-size:11px;position:absolute;right:6px;top:50%;transform:translateY(-50%);pointer-events:none;}
  .remove{width:24px;height:32px;border:none;background:none;color:var(--muted);font-size:16px;cursor:pointer;}
  .remove:hover{color:var(--danger);}
</style>
