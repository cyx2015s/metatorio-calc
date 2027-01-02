<script lang="ts">
  import type { ServicePreview_Serialize as Preview, Transfer } from "$lib/runtime/space-exploration-bindings";
  import { presentFlow } from "$lib/dual-var";
  import Icon from "$lib/ui/Icon.svelte";
  import { localize,number,type Zone,type Choice } from "./plan";
  import Picker from "./Picker.svelte";

  let {modes, zones, choice=$bindable(0), pending, error}:{
    modes:Preview[];zones:Map<number,Zone>;choice:number;pending:boolean;error:string;
  }=$props();
  let rates=$state(false);
  const mode=$derived(modes[choice]);
  const ports=$derived.by(()=>{
    const rows=new Map<number, Transfer[]>();
    for (const entry of mode?.transfers??[]){
      const row=rows.get(entry.zone)??[];
      row.push(entry); rows.set(entry.zone,row);
    }
    return rows;
  });
  const options=$derived(modes.length<2 ? [] : modes.map((m,i):Choice=>{
    const output=m.transfers.find(t=>(t.amount??0)>0);
    const p=output && presentFlow(output.flow,localize);
    return {value:String(i),name:p?.label??m.title,icon:p?.name,kind:p?.type};
  }));
  function quantity({flow,amount}: Transfer, seconds:number) {
    const energy=flow==="Electricity" || (typeof flow==="object" && !!flow.HeatAt);
    const sign=(amount??0)<0 ? "−":"+";
    const unit=energy ? (rates?" MW":" MJ") : rates ? " /s" : "";
    return sign+number(Math.abs(amount??0)/(rates?seconds:1)/(energy?1e6:1))+unit;
  }
</script>

<section aria-label="班次结算" class="quote" aria-busy={pending}>
  <header>
    <strong>班次结算</strong>
    <div class="switch">
      <button type="button" aria-pressed={!rates} onclick={()=>rates=false}>每趟</button>
      <button type="button" aria-pressed={rates} onclick={()=>rates=true}>每秒</button>
    </div>
  </header>
  {#if error}
    <div class="alert" role="alert">{error}</div>
  {:else if mode}
    {#if modes.length>1}
      <small>{modes.length} 个候选 · 选择预览货物</small>
      <Picker title="预览货物" choices={options} value={String(choice)} select={id=>choice=Number(id)}/>
    {/if}
    <div class="period"><span>周期</span><b>{number(mode.seconds)} 秒</b></div>
    {#each [...ports] as [id,entries] (id)}
      <section class="stock">
        <h4>{zones.get(id)?.name??("#"+id)}</h4>
        {#each entries as entry}
          {@const p=presentFlow(entry.flow,localize)}
          <div class="term">
            <Icon type={p.type} name={p.name} size={23}/>
            <div title={p.identifier}>
              <span>{p.label}</span>
              {#if p.qualifiers.length && p.quality!=="normal"}<small>{p.qualifiers.join(" · ")}</small>{/if}
            </div>
            <b class:out={(entry.amount??0)>0}>{quantity(entry,mode.seconds||1)}</b>
          </div>
        {/each}
      </section>
    {/each}
    <div class="facts">
      {#each mode.facts as fact}
        <div><span>{fact.label}</span><b>{number(fact.value)} {fact.unit}</b></div>
      {/each}
    </div>
    <div class="notes">
      {#each mode.notes as note}<p>{note}</p>{/each}
    </div>
  {:else}
    <small>{pending?"正在结算…":"添加班次后可查看两端的实际收支。"}</small>
  {/if}
</section>

<style>
  .quote{display:grid;gap:12px;align-content:start;}
  header,.period,.facts div{display:flex;align-items:baseline;justify-content:space-between;gap:8px;}
  header{align-items:center;font-size:14px;}
  .switch{display:flex;background:var(--card);border-radius:6px;padding:2px;}
  .switch button{cursor:pointer;border:none;color:var(--muted);border-radius:4px;background:none;font-size:12px;padding:4px 9px;}
  .switch [aria-pressed=true]{background:var(--panel);color:var(--accent);box-shadow:var(--shadow-sm);}
  .period{color:var(--muted);}
  .stock{display:grid;gap:6px;}
  h4{font-size:12px;font-weight:600;margin:0 0 3px;border-bottom:1px solid var(--line);padding:0 0 6px;}
  .term{display:grid;grid-template-columns:auto minmax(0,1fr) auto;align-items:center;gap:6px;}
  .term span,.term small{display:block;overflow-wrap:anywhere;}
  b{font:600 12px var(--mono);font-variant-numeric:tabular-nums;}
  .term b{color:var(--warn);}
  .term b.out{color:var(--ok);}
  .facts{display:grid;gap:6px;background:var(--panel);border:1px solid var(--line);padding:10px;border-radius:7px;}
  .facts span,.notes p{font-size:12px;color:var(--muted);}
  .notes p{line-height:1.6;margin:0 0 7px;}
</style>
