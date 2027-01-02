<script lang="ts">
  import { onMount, untrack } from "svelte";
  import { runtime } from "$lib/runtime/store.svelte";
  import { guardWindow } from "$lib/documents/exit.svelte";
  import { commands } from "$lib/runtime/bindings";
  import { commands as plugins } from "$lib/runtime/plugin-bindings";
  import type { Request_Deserialize, Reply_Serialize, Survey_Serialize as Survey,
    ServicePreview_Serialize as Preview } from "$lib/runtime/space-exploration-bindings";
  import type { ProcessEditor, ProcessKey_Serialize as Key } from "$lib/runtime/bindings";
  import { diagnosticFrom } from "$lib/diagnostic";
  import Icon from "$lib/ui/Icon.svelte";
  import ServiceForm from "./ServiceForm.svelte";
  import Quote from "./Quote.svelte";
  import {methods,number,kinds,localize,zoneChoices,nextService,
    type Editor,type Service,type FlightPlan} from "./plan";

  let {source,close,focus}: {source:ProcessEditor;close:()=>void;focus?:Key}=$props();
  const {project,factory,pin,qualities}=untrack(()=>({
    project:runtime.selectedProjectId!,factory:runtime.selectedScope!,
    pin:runtime.catalogPin!,qualities:runtime.catalogIndex?.qualities??[],
  }));
  const guard=runtime.captureEdit(project);
  const query = (request:Request_Deserialize) =>
    commands.queryProcessEditor(pin,source.provider,request) as Promise<Reply_Serialize>;
  let file:HTMLInputElement;
  let editor=$state.raw<Editor>();
  let survey=$state.raw<Survey>();
  let stations=$state<number[]>([]);
  let services=$state<Service[]>([]);
  let selected=$state<number>();
  let selectedIndex=$derived(services.findIndex(s=>s.id===selected));
  const service=$derived(services[selectedIndex]);
  const plan=$derived<FlightPlan|undefined>(survey && {survey,stations,services});
  const zones=$derived(new Map(survey?.zones.map(z=>[z.id,z])));
  const choices=$derived(zoneChoices(survey?.zones??[]));
  const assigned=$derived(new Set(services.flatMap(s=>[s.from,s.to])));
  let stationFilter=$state("");
  let stationLimit=$state(50);
  const filtered=$derived.by(()=>{
    const search=stationFilter.trim().toLowerCase();
    const entries=survey?.zones.filter(z=>!search ||
      [z.name,kinds[z.kind],z.id,z.resource,z.resource && localize("entity",z.resource)].join(" ").toLowerCase().includes(search))??[];
    return entries.sort((a,b)=>Number(assigned.has(b.id))-Number(assigned.has(a.id)) ||
      Number(b.discovered)-Number(a.discovered) || a.id-b.id);
  });
  let modes=$state.raw<Preview[]>([]);
  let choice=$state(0);
  let pending=$state(false);
  let busy=$state(false);
  let message=$state("");
  let error=$state("");
  let flightError=$state("");
  let confirmation=$state<"reset"|"discard"|undefined>();
  const changes=$derived(survey!==editor?.plan?.survey ||
    JSON.stringify(stations)!==JSON.stringify(editor?.plan?.stations??[]) ||
    JSON.stringify(services)!==JSON.stringify(editor?.plan?.services??[]));

  function show(node:HTMLDialogElement){
    node.showModal();
    return {destroy:()=>node.close()};
  }
  guardWindow(() => ({unsaved: changes ? [source.label+" · 未应用的草稿"] : [],writing:busy}));
  function restore(data?:FlightPlan){
    survey=data?.survey;
    services=data?.services??[];
    stations=data?.stations??[];
    selected=services[0]?.id;
    stationFilter="";
    confirmation=undefined;
    error=message="";
  }
  function exit(){
    if(busy)return;
    if(confirmation) confirmation=undefined;
    else if(changes) confirmation="discard";
    else close();
  }

  async function perform(action:()=>Promise<void>){
    if(busy)return;
    busy=true; message=error="";
    try {await action();}
    catch(e){error=diagnosticFrom(e).message;}
    finally {busy=false;}
  }
  onMount(()=>{void perform(async()=>{
    const response=await query({type:"open", focus});
    if(response.type!=="editor")throw Error("未获得物流设备清单");
    editor=response.data;
    restore(editor.plan??undefined);
    if(editor.service)selected=editor.service;
  });});

  async function readMap(input?:File) {
    await perform(async()=>{
      const response=await query(input ? {type:"import",text:await input.text()} : {type:"example"});
      if(response.type!=="imported")throw Error("未获得星图");
      const map=response.survey;
      if(survey && (stations.length || services.length)) {
        if(map.seed!==survey.seed || map.force!==survey.force){
          throw Error("地图种子或势力不同。请先清空现有班次，或在新项目中导入。");
        }
        const byId=new Map(map.zones.map(z=>[z.id,z]));
        for(const id of [...assigned,...stations]){
          const z=byId.get(id), old=zones.get(id);
          if(!z||!old||z.kind!==old.kind||z.parent!==old.parent||((z.surface===1)!==(old.surface===1))){
            throw Error("新星图缺少原站点或其身份已更改，保留了当前星图。请检查 "+(old?.name??id));
          }
        }
      }
      survey=map;
      error=""; stationFilter="";
      if(!services.length && map.zones.length>1) add();
    });
  }
  function add(duplicate?:Service) {
    if(!plan||!editor)return;
    const entry=nextService(plan,editor,duplicate && $state.snapshot(duplicate));
    services.push(entry);
    selected=entry.id;
    error=message="";
  }
  function remove(){
    services.splice(selectedIndex,1);
    selected=services[0]?.id;
    error="";
  }

  // Only the two touched stops cross IPC on a keystroke. This request is
  // read-only. Apply validates all services together, against the full map.
  $effect(()=>{
    const snapshot=survey;
    const row=service && $state.snapshot(service);
    choice=0; modes=[]; flightError="";
    if(!snapshot||!row){pending=false;return;}
    const stops=[...new Set([row.from,row.to])].flatMap(id=>zones.get(id)??[]);
    let live=true;
    pending=true;
    const timer=setTimeout(async()=>{
      try {
        const result=await query({type:"preview",
          plan:{survey:{...snapshot,zones:stops},stations:[],services:[row]}});
        if(live && result.type==="preview"){
          modes=result.schedule.modes;
          if(focus)choice=Math.max(0,modes.findIndex(m=>m.process.id===focus?.id));
        }
      } catch(e){
        if(live)flightError=diagnosticFrom(e).message;
      } finally {if(live)pending=false;}
    },120);
    return ()=>{live=false;clearTimeout(timer);};
  });

  async function apply(addRow:boolean) {
    if(addRow && !modes[choice])return;
    const install:[number,Preview["process"]]|undefined=addRow ? [factory.id,modes[choice].process] : undefined;
    await perform(async()=>{
      await runtime.send({scope:"project",action:{project,action:{
        "configure-processes":{provider:source.provider,install,
          plan:plan ? {revision:source.revision,input:$state.snapshot(plan)} : null}
      }}},guard);
      close();
    });
  }
</script>

<dialog aria-label={source.label} use:show oncancel={e=>{e.preventDefault();exit();}}>
  <div class="se" class:empty={!survey}>
    <header>
      <span class="mark" aria-hidden="true">
        <svg viewBox="0 0 32 32" width="28" height="28" fill="none" stroke="currentColor" stroke-width="1.6">
          <circle cx="16" cy="16" r="9" />
          <ellipse cx="16" cy="16" rx="15.5" ry="4" transform="rotate(-32 16 16)" />
          <circle cx="25" cy="5" r="2.7" fill="currentColor" stroke="none"/>
        </svg>
      </span>
      <div class="identity">
        <h2>{source.label}</h2>
        {#if survey}
          <small>SE {survey.se} · {survey.force} · 种子 {survey.seed} · {survey.zones.length} 个区域</small>
        {:else}
          <small>将存档里的星系、运输班次和两端库存带入当前项目</small>
        {/if}
      </div>
      <input type="file" hidden accept="application/json,.json" aria-label="选择星图文件" bind:this={file} onchange={()=>{
        const f=file.files?.[0];file.value="";
        if(f)void readMap(f);
      }}/>
      {#if survey}
        <button class="minor" type="button" disabled={busy} onclick={()=>file.click()}>更新星图</button>
        <button class="minor" type="button" disabled={busy} onclick={()=>confirmation="reset"}>清空</button>
      {/if}
      <button type="button" class="close" title="关闭" aria-label="关闭物流编辑器" disabled={busy} onclick={exit}>×</button>
    </header>
    {#if !editor}
      <div class="blank">{error?"物流设备清单不可用":"正在读取物流设备…"}</div>
    {:else if !survey}
      <div class="start">
        <div class="intro">
          <strong>从游戏导入星图</strong>
          <p>只读取当前势力发现的区域、货运科技和设备频道。星图与班次随工程保存。</p>
        </div>
        <section class="steps">
          <span>1</span>
          <div>
            <strong>启用伴随 Mod</strong>
            <p>把导出的压缩包放入异星工厂的 mods 文件夹，重启游戏并启用 Metatorio SE。</p>
            <button type="button" class="minor" disabled={busy} onclick={()=>perform(async()=>{
              if(await plugins.saveCompanion(source.provider))message="已保存伴随 Mod。请在游戏内启用后导出星图。";
            })}>导出伴随 Mod</button>
          </div>
          <span>2</span>
          <div>
            <strong>在存档中运行 <code>/metatorio-se</code></strong>
            <p>在 script-output 中找到 metatorio-se.json。管理员可用 <code>/metatorio-se all</code> 包含未探索区域。</p>
          </div>
        </section>
        <div class="actions">
          <button class="primary" disabled={busy} onclick={()=>file.click()}>选择星图文件</button>
          <button class="minor" disabled={busy} onclick={()=>readMap()}>试用示例星图</button>
        </div>
      </div>
    {:else}
      <div class="body">
        <nav aria-label="物流班次">
          <button type="button" class="station-tab" aria-pressed={!service} onclick={()=>selected=undefined}>
            站点与星图 <span>{new Set([...assigned,...stations]).size}</span>
          </button>
          <div class="section-label">运输班次 <span>{services.length}</span></div>
          <div class="services">
            {#each services as row (row.id)}
              <button type="button" class="route" aria-pressed={row.id===selected} onclick={()=>selected=row.id}>
                <Icon name={methods[row.vehicle.type][1]} size={26}/>
                <div>
                  <strong>{row.name||"未命名"}</strong>
                  <small>{zones.get(row.from)?.name} → {zones.get(row.to)?.name}</small>
                </div>
              </button>
            {:else}<small>尚未设置班次</small>{/each}
          </div>
          <button type="button" class="minor" disabled={survey.zones.length<2} onclick={()=>add()}>＋ 新建班次</button>
        </nav>
        {#if service}
          <div class="form">
            <div class="section-head">
              <strong>运输设置</strong>
              <button type="button" class="minor" onclick={()=>add(service)}>复制</button>
              <button type="button" class="minor danger" onclick={remove}>删除班次</button>
            </div>
            {#key service.id}
              <ServiceForm {editor} {zones} {choices} {qualities} bind:service={services[selectedIndex]}/>
            {/key}
          </div>
          <aside><Quote {modes} {zones} bind:choice {pending} error={flightError}/></aside>
        {:else}
          <section class="map">
            <div class="section-head">
              <strong>项目站点</strong>
              <input type="search" aria-label="搜索站点" placeholder="地名、编号或主要矿物" bind:value={stationFilter}/>
            </div>
            <p>班次两端自动启用。勾选其他区域可单独建站。仅启用的区域会加入地点选择器。</p>
            <div class="research">
              <span>货损系数 <b>{number(survey.rocket.cargo_loss)}</b></span>
              <span>偏航系数 <b>{number(survey.rocket.survivability_loss)}</b></span>
              <span>回收系数 <b>{number(survey.rocket.reusability)}</b></span>
            </div>
            {#each filtered.slice(0,stationLimit) as zone (zone.id)}
              {@const used=assigned.has(zone.id)}
              <label class="station">
                <input type="checkbox" checked={used || stations.includes(zone.id)} disabled={used}
                  onchange={e=>{stations=e.currentTarget.checked?[...stations,zone.id]:stations.filter(id=>id!==zone.id)}}/>
                <div>
                  <strong>{zone.name}</strong> <small>#{zone.id}</small>
                  <small>{kinds[zone.kind]} · {used?"班次停靠":zone.discovered?"已发现":"未探索"} · 日照 {number((zone.solar??0)*100)}%</small>
                </div>
                <div class="minerals">
                  {#each zone.deposits??[] as name}<Icon type="entity" {name} size={20}/>{/each}
                </div>
              </label>
            {:else}<p>没有匹配的区域。</p>{/each}
            {#if filtered.length>stationLimit}
              <button type="button" class="minor" onclick={()=>stationLimit+=50}>加载更多 · 共 {filtered.length} 个区域</button>
            {/if}
          </section>
        {/if}
      </div>
    {/if}
    <div class="end">
      {#if error}<div class="alert" role="alert">{error}</div>{/if}
      {#if message}<div role="status">{message}</div>{/if}
      {#if editor?.equipment.warnings.length}
        <details><summary>有 {editor.equipment.warnings.length} 条物流规则不可用</summary>
          {#each editor.equipment.warnings as text}<p>{text}</p>{/each}
        </details>
      {/if}
      {#if confirmation}
        <footer>
          <p>{confirmation==="discard"?"放弃本次未应用的班次修改？":"清空星图、站点和所有班次？应用后才会改动项目。"}</p>
          <button class="minor" onclick={()=>confirmation=undefined}>取消</button>
          <button class="minor danger" onclick={()=>confirmation==="discard"?close():restore()}>
            {confirmation==="discard"?"放弃修改":"清空星图"}
          </button>
        </footer>
      {:else if survey || editor?.plan}
        <footer>
          <p>{focus?"修改同一班次会更新项目中使用它的所有行。":changes?"应用后，项目中的所有工厂均可选用这些班次。":"可加入当前生产表，或在自动规划时按需选用。"}</p>
          <button type="button" class="minor" disabled={busy||!changes||pending||!!flightError} onclick={()=>apply(false)}>
            {survey?"应用到项目":"从项目移除"}
          </button>
          {#if service && !focus}
            <button type="button" class="primary" title={"加入工厂「"+factory.name+"」"} disabled={busy||pending||!modes[choice]} onclick={()=>apply(true)}>
              {changes?"应用并加入生产表":"加入生产表"}
            </button>
          {/if}
        </footer>
      {/if}
    </div>
  </div>
</dialog>

<style>
  dialog{background:var(--panel);border:1px solid var(--line);border-radius:13px;padding:0;color:var(--text);
    max-width:calc(100vw - 22px);max-height:calc(100dvh - 26px);box-shadow:var(--shadow-strong);overflow:hidden;}
  dialog::backdrop{background:var(--backdrop);}
  .se{width:min(1180px,calc(100vw - 24px));height:min(790px,calc(100dvh - 28px));display:grid;
    grid-template-rows:auto minmax(0,1fr) auto;font-size:13px;line-height:1.45;}
  .se.empty{width:min(660px,calc(100vw - 24px));height:auto;max-height:calc(100dvh - 28px);}
  header,footer,.actions,.section-head{display:flex;gap:10px;align-items:center;}
  header{padding:15px 20px;border-bottom:1px solid var(--line);}
  .mark{display:grid;place-items:center;border-radius:10px;background:var(--accent-dim);color:var(--accent);width:41px;height:41px;flex:none;}
  .identity{min-width:0;margin-right:auto;}
  .identity small{display:block;overflow:hidden;text-overflow:ellipsis;white-space:nowrap;}
  h2{margin:0;font-size:16px;line-height:1.5;}
  p{margin:0;line-height:1.65;color:var(--muted);}
  strong{font-weight:600;}
  .se :global(small){font-size:12px;color:var(--muted);line-height:1.4;}
  .se :global(button){font-family:inherit;}
  .se :global(button:disabled){opacity:.54;cursor:default;}
  .se :global(.minor),.primary{display:inline-flex;align-items:center;justify-content:center;gap:5px;cursor:pointer;
    padding:6px 10px;border-radius:6px;white-space:nowrap;font-size:12px;font-weight:550;}
  .se :global(.minor){background:var(--panel);color:var(--text);border:1px solid var(--line);}
  .se :global(.minor:hover:enabled){background:var(--card-hover);border-color:var(--line-strong);}
  .se :global(.minor.danger){color:var(--danger);}
  .primary{background:var(--accent);border:1px solid var(--accent);color:var(--accent-ink);}
  .primary:hover:enabled{filter:brightness(1.1);}
  .close{font-size:22px;border:0;background:transparent;color:var(--muted);cursor:pointer;line-height:1;}
  .se :global(input:not([hidden],[type=checkbox])),.se :global(select){
    background:var(--input-bg);min-width:0;height:32px;box-sizing:border-box;padding:5px 8px;
    border:1px solid var(--line);color:var(--text);font:inherit;border-radius:6px;}
  .se :global(input[type=number]){font:13px var(--mono);appearance:textfield;}
  .se :global(input[type=number]::-webkit-inner-spin-button){appearance:none;}
  .se :global(input:focus),.se :global(select:focus){outline:1px solid var(--accent-line);outline-offset:0;}
  .form :global(label:not(.period,.measure)){display:grid;gap:5px;min-width:0;color:var(--muted);font-size:12px;}
  .form :global(strong){font-size:12px;color:var(--muted);}
  .se :global(.alert){background:var(--danger-dim);color:var(--danger);border:1px solid var(--danger-line);
    border-radius:7px;padding:9px 12px;overflow-wrap:anywhere;line-height:1.6;}
  .start,.blank{padding:24px;overflow:auto;}
  .start{display:grid;gap:20px;}
  .intro strong{font-size:18px;}
  .steps{display:grid;grid-template-columns:26px 1fr;gap:20px 12px;align-items:start;background:var(--panel-elev);border-radius:9px;padding:18px;}
  .steps>span{border-radius:50%;display:grid;place-items:center;height:26px;background:var(--accent-dim);color:var(--accent);font-weight:bold;}
  .steps strong{font-size:14px;}
  .steps p,.intro p{margin:4px 0 9px;}
  .steps code{color:var(--accent);font-family:var(--mono);user-select:text;}
  .body{min-height:0;display:grid;grid-template-columns:minmax(178px, 20%) minmax(0,1fr) minmax(295px,31%);}
  nav,aside,.map,.form{min-width:0;overflow-y:auto;overscroll-behavior:contain;}
  nav,aside{background:var(--panel-elev);}
  nav{border-right:1px solid var(--line);display:flex;flex-direction:column;gap:12px;padding:14px 12px;}
  nav button{border:1px solid transparent;border-radius:7px;cursor:pointer;background:none;color:var(--text);padding:9px;text-align:left;}
  .station-tab,.section-label{display:flex;align-items:center;justify-content:space-between;}
  .station-tab{font-size:13px;font-weight:600;}
  .section-label{color:var(--faint);font-size:12px;padding:12px 9px 0;border-top:1px solid var(--line);}
  .services{display:flex;flex-direction:column;overflow:auto;gap:4px;}
  .route{display:flex;gap:8px;align-items:center;}
  .route div{min-width:0;}
  .route strong,.route small{display:block;overflow:hidden;text-overflow:ellipsis;white-space:nowrap;}
  .route small{margin-top:3px;font-size:11px;}
  nav button:hover{background:var(--card-hover);}
  nav button[aria-pressed=true]{border-color:var(--accent-line);background:var(--accent-dim);color:var(--accent);}
  .form,.map,aside{padding:18px;}
  .form{display:flex;flex-direction:column;gap:14px;}
  .form>*{flex:none;}
  aside{border-left:1px solid var(--line);}
  .section-head strong{margin-right:auto;font-size:14px;color:var(--text);}
  .map{grid-column:2/-1;}
  .map p{margin:12px 0;}
  .research{display:flex;gap:20px;flex-wrap:wrap;background:var(--card);padding:12px;margin:10px 0 18px;border-radius:8px;color:var(--muted);}
  .station{display:flex;align-items:center;gap:12px;padding:12px 0;border-top:1px solid var(--line);}
  .station small:last-child{display:block;}
  .minerals{margin-left:auto;display:flex;gap:3px;justify-content:end;flex-wrap:wrap;max-width:50%;}
  .end{max-height:30vh;overflow:auto;}
  .end .alert,.end [role=status],details{margin:10px 18px;}
  details{color:var(--warn);}
  footer{border-top:1px solid var(--line);padding:13px 18px;}
  footer p{margin-right:auto;font-size:12px;}
  @media(max-width:950px){
    .body{grid-template-columns:172px minmax(0,1fr);overflow:auto;align-content:start;}
    nav{grid-row:span 2;position:sticky;top:0;max-height:62dvh;}
    aside{grid-column:2/-1;border:0;border-top:1px solid var(--line);}
    .form,aside,.map{overflow:visible;padding:14px;}
  }
  @media(max-width:650px){
    .body{display:block;}
    nav{position:static;border:0;}
    header,footer{padding:9px;flex-wrap:wrap;gap:6px;}
    .mark{display:none;}
    .identity{max-width:49vw;}
    footer p{width:100%;}
  }
</style>
