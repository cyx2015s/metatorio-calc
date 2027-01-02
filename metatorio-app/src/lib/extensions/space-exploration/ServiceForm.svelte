<script lang="ts">
  import Icon from "$lib/ui/Icon.svelte";
  import Cargo from "./Cargo.svelte";
  import Picker from "./Picker.svelte";
  import {
    kinds,localize,methods,methodKeys,newVehicle,number,
    type Editor,type Method,type Service,type Vehicle,type Zone,type Choice,
  } from "./plan";

  let {editor,service=$bindable(),zones,choices,qualities}:{
    editor:Editor;service:Service;zones:Map<number,Zone>;choices:Choice[];qualities:string[];
  }=$props();
  const a=$derived(zones.get(service.from));
  const b=$derived(zones.get(service.to));
  const channels=$derived((a?.links??[]).filter(i=>b?.links?.includes(i)));
  const e=$derived(editor.equipment);
  const rounds=$derived.by(()=>[
    {value:"",name:"全部可包装货物",detail:Object.keys(e.rounds).length+" 种候选"},
    ...Object.entries(e.rounds).map(([value,r])=>({
      value, name:localize("item",r.item),detail:r.amount+" 件 / 发",icon:r.item
    }))
  ]);
  // Preserve a draft when comparing vehicles, but publish just one.
  const drafts = new Map<Method,Vehicle>();
  function switchTo(method: Method){
    if (method===service.vehicle.type) return;
    drafts.set(service.vehicle.type,$state.snapshot(service.vehicle));
    service.vehicle=drafts.get(method)??newVehicle(method,editor,channels[0]);
  }
  function reverse(){
    [service.from,service.to]=[service.to,service.from];
  }
</script>

{#snippet facts(zone:Zone|undefined)}
  {#if zone}
    <small>{kinds[zone.kind]} · {number((zone.solar??0)*100)}% 日照{zone.discovered?"":" · 未探索"}</small>
  {/if}
{/snippet}

<div class="line">
  <label>班次名称<input aria-label="班次名称" type="text" bind:value={service.name}/></label>
  <label class="price" title="每条持续运行的线路占用的目标费用，不含物资及能源">
    线路成本<input type="number" min="0" step="any" bind:value={service.cost}/>
  </label>
</div>
<div class="stations">
  <div class="port">
    <strong>出发</strong>
    <Picker title="出发站" {choices} value={String(service.from)} select={id=>service.from=Number(id)}/>
    {@render facts(a)}
  </div>
  <button class="minor" type="button" title="交换两端" aria-label="交换两端" onclick={reverse}>⇄</button>
  <div class="port">
    <strong>到达</strong>
    <Picker title="到达站" {choices} value={String(service.to)} select={id=>service.to=Number(id)}/>
    {@render facts(b)}
  </div>
</div>
<div class="vehicles">
  {#each methodKeys as method}
    {@const [name,icon]=methods[method]}
    <button type="button" aria-label={name} aria-pressed={service.vehicle.type===method} onclick={()=>switchTo(method)}>
      <Icon name={icon} size={27} bare/>{name}
    </button>
  {/each}
</div>
{#if "seconds" in service.vehicle}
  <label class="period">
    {service.vehicle.type==="ship" || service.vehicle.type==="elevator" ? "往返周期" : "每批周期"}
    <input type="number" min="0" step="any" bind:value={service.vehicle.seconds}/>
    <span>秒，含装卸等待</span>
  </label>
{/if}
{#if service.vehicle.type==="rocket"}
  <label>回收范围
    <select bind:value={service.vehicle.landing}>
      <option value="pad">仅计入着陆台的货物</option>
      <option value="salvage">着陆台 + 人工收集散落物资</option>
      <option value="padless">无着陆台，全靠人工收集</option>
    </select>
  </label>
  <Cargo {editor} title="装货" bind:cargo={service.vehicle.cargo} {qualities} limit={e.rocket_slots}/>
{:else if service.vehicle.type==="cannon"}
  <strong>投送货物</strong>
  <Picker title="投送货物" choices={rounds} value={service.vehicle.recipe??""} select={recipe=>{
    if(service.vehicle.type==="cannon")service.vehicle.recipe=recipe||null;
  }}/>
  {#if qualities.length>1}
    <label>货物与包裹品质
      <select bind:value={service.vehicle.quality}>
        {#each qualities as q}<option value={q}>{localize("quality",q)}</option>{/each}
      </select>
    </label>
  {/if}
  <small>选择全部时，自动规划可以按需选用各包装配方。加入生产表时只添加右侧预览中的货物。</small>
{:else if service.vehicle.type==="elevator"}
  {@const train=service.vehicle.train}
  <label>电网净输送（MW）
    <input aria-label="电网净输送" type="number" step="any" bind:value={service.vehicle.power_mw}/>
  </label>
  <small>正数送往轨道，负数送回地面。清空上下行货物可只输电。</small>
  <div class="consist">
    <strong>机车</strong>
    <select aria-label="机车型号" bind:value={train.engine}>
      {#each Object.keys(e.fleet.engines) as name}<option value={name}>{localize("entity",name)}</option>{/each}
    </select>
    <input aria-label="机车数量" type="number" min="1" bind:value={train.engines}/>
    <strong>货车</strong>
    <select aria-label="货车型号" bind:value={train.wagon}>
      {#each Object.keys(e.fleet.wagons) as name}<option value={name}>{localize("entity",name)}</option>{/each}
    </select>
    <input aria-label="货车数量" type="number" min="0" bind:value={train.wagons}/>
    <strong>液罐车</strong>
    <select aria-label="液罐车型号" bind:value={train.tank}>
      {#each Object.keys(e.fleet.tanks) as name}<option value={name}>{localize("entity",name)}</option>{/each}
    </select>
    <input aria-label="液罐车数量" type="number" min="0" bind:value={train.tanks}/>
  </div>
  <label>维护缆绳补给站
    <select bind:value={service.vehicle.cable_at_orbit}>
      <option value={false}>地面端</option>
      <option value={true}>轨道端</option>
    </select>
  </label>
  {#each ["up","down"] as direction}
    {@const hold=direction==="up"?service.vehicle.up:service.vehicle.down}
    <Cargo {editor} title={direction==="up"?"上行":"下行"} bind:cargo={hold.cargo} bind:liquids={hold.liquids} {qualities}
      limit={(e.fleet.wagons[train.wagon]??0)*train.wagons}/>
  {/each}
{:else if service.vehicle.type==="ship"}
  <label>飞船结构应力<input type="number" min="0" step="any" bind:value={service.vehicle.stress}/></label>
  {#each ["outbound","inbound"] as direction}
    {@const leg=direction==="outbound"?service.vehicle.outbound:service.vehicle.inbound}
    {@const label=direction==="outbound"?"去程":"返程"}
    <div class="leg">
      <strong>{label} · {direction==="outbound"?a?.name:b?.name} 出发</strong>
      <div class="line">
        <label>起飞推进剂
          <select bind:value={leg.booster}>
            <option value="rocket">液态火箭燃料</option>
            <option value="ion">离子流</option>
            <option value="antimatter">反物质流</option>
          </select>
        </label>
        <label>停靠补电（MJ）<input type="number" step="any" min="0" bind:value={leg.recharge_mj}/></label>
      </div>
      <Cargo {editor} title={label+"货物"} bind:cargo={leg.load.cargo} bind:liquids={leg.load.liquids} {qualities}/>
      <Cargo {editor} title={label+"巡航消耗"} bind:cargo={leg.stores.cargo} bind:liquids={leg.stores.liquids} {qualities}/>
      <small>巡航消耗按实测填写，包括推进剂和弹药。起飞推进剂单独结算。</small>
    </div>
  {/each}
{:else if service.vehicle.type==="beam"}
  <div class="line">
    <label>注入器数量<input type="number" min="1" step="1" bind:value={service.vehicle.injectors}/></label>
    <label>接收温度（℃）<input type="number" min="15" step="any" bind:value={service.vehicle.temperature}/></label>
  </div>
{:else if service.vehicle.type==="capsule"}
  <label>乘员携带物品（格）<input type="number" min="0" bind:value={service.vehicle.passenger_stacks}/></label>
  <small>需手动驾驶，仅可选择星图中的相邻落点。乘员背包影响燃料用量，不计入交付。</small>
  <Cargo {editor} title="舱内货物" bind:cargo={service.vehicle.cargo} {qualities} limit={e.capsule_slots}/>
{:else if service.vehicle.type==="linked"}
  <label>共享频道
    <select bind:value={service.vehicle.channel} disabled={!channels.length}>
      {#each channels as id}<option value={id}>#{id}</option>{:else}<option value={0}>未找到公共频道</option>{/each}
    </select>
  </label>
  <Cargo {editor} title="装卸" bind:cargo={service.vehicle.cargo} {qualities} limit={e.link_slots} allowBanned/>
{/if}

<style>
  .line{display:flex;gap:12px;align-items:end;}
  .line label{flex:1;min-width:0}
  .line .price{flex:0 1 110px}
  .stations{display:grid;grid-template-columns:minmax(0,1fr) auto minmax(0,1fr);align-items:start;gap:8px;}
  .port{display:grid;gap:6px;min-width:0;}
  .stations button{align-self:start;margin-top:23px;height:32px;font-size:17px;}
  .vehicles{display:grid;grid-template-columns:repeat(auto-fit,minmax(56px,1fr));gap:4px;padding-top:5px}
  .vehicles button{font-size:11px;line-height:1.4;white-space:nowrap;display:grid;justify-items:center;gap:5px;
    padding:8px 3px;border-radius:7px;border:1px solid transparent;background:var(--card);color:var(--muted);cursor:pointer;}
  .vehicles button[aria-pressed=true]{background:var(--accent-dim);color:var(--accent);border-color:var(--accent-line);font-weight:600;}
  .vehicles button:hover{border-color:var(--accent-line);}
  .period{display:flex;align-items:center;gap:8px;flex-wrap:wrap;}
  .period input{width:104px;}
  .period span{font-weight:400;color:var(--faint);}
  .consist{display:grid;grid-template-columns:auto minmax(0,1fr) 72px;gap:7px;align-items:center;}
  .leg{min-width:0;padding:10px;border-radius:8px;border:1px solid var(--line);display:grid;gap:10px;}
</style>
