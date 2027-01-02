// Browser regression for the mechanism workspace. IPC is mocked: this tests UI
// layout/interactions, not Factorio data or the LP solver. See docs/mechanic-workspace.md.
const { withBrowser, waitFor, pause } = require("./browser-harness.cjs");
const { installLayoutEdits } = require("./layout-edits.cjs");
const assert = require("node:assert/strict");

async function seed(page, count, withHeat = false, routes = []) {
 await page.addInitScript(installLayoutEdits);
 await page.addInitScript(({count,withHeat,routes})=>{
  const q=(id,quality='normal')=>({id,quality});
  const names = {
    "iron-plate": "铁板",
    "iron-ore": "铁矿石",
    "steel-plate": "钢材",
    "assembling-machine-2": "组装机 2 型",
    "speed-module-3": "速度插件 3",
    "quality-module-3": "品质插件 3",
    beacon: "插件塔",
    water: "水",
    brine: "盐湖",
    steam: "蒸汽",
    boiler: "锅炉",
    "nuclear-reactor": "核反应堆",
    "solar-panel": "太阳能板",
    accumulator: "蓄电池",
    coal: "煤炭",
    land: "土地",
    lava: "岩浆",
    normal: "普通",
    rare: "稀有",
    legendary: "传说",
  };
  const config={modules:[q('quality-module-3','rare'),q('quality-module-3','rare'),q('speed-module-3','legendary')],beacons:[{beacon:q('beacon','rare'),count:8,share:8,modules:[[q('speed-module-3','legendary'),16]]}]};
  const mode=(id,tile,fluids,device='assembling-machine-2',quality='rare')=>({
    process:{provider:'field/test',revision:3,id},title:'循环抽取',tile,machine:q(device,quality),fluids,
  });
  // The private installation is never part of the published catalog.
  const processes=window.__testProcesses=[
    mode('{"serial":9007199254740992}', 'water', ['water']),
    mode('{"serial":9007199254740993}', 'brine', ['brine']),
    mode('alt', 'water', ['water'], 'boiler'),
    mode('high', 'water', ['water'], 'assembling-machine-2','legendary'),
    {...mode('closed', null),title:'循环回收',process:{provider:'external',revision:4,id:'closed'}},
  ];
  const variants=[
   {type:'recipe',recipe:q('iron-plate'),machine:q('assembling-machine-2'),modules:config,fuel:null},
   {type:'recipe',recipe:q('iron-plate','rare'),machine:q('assembling-machine-2'),modules:config,fuel:null},
   {type:'mining',resource:'iron-ore',machine:q('assembling-machine-2'),modules:config,fuel:null},
   {type:'boiler',machine:q('boiler'),fluid:'water',input:15,output:165,heat:null,fuel:null},
   {type:'reactor',machine:q('nuclear-reactor'),neighbours:4,fuel:null},
   {type:'solar',machine:q('solar-panel'),accumulator:q('accumulator')},
   {type:'generator',machine:q('boiler'),fluid:'steam',input:500},
   {type:'fluid-heat',fluid:'steam',input:500},
   {type:'virtual-science',item:q('iron-plate','rare')},
   {type:'spoil',item:q('iron-plate')},
   {type:'plant',item:q('iron-plate')},
   {type:'item-fuel',item:q('coal')},
   {type:'fluid-fuel',fluid:'steam'},
   {type:'item-launch',item:q('iron-plate'),launch:'weight'},
   {type:'process',process:processes[0].process,machine:processes[0].machine},
   {type:'tile-dispose',tile:'lava',item:q('iron-plate')}
  ];
  const mechanics=Array.from({length:count},(_,i)=>({id:i+1,enabled:true,mechanic:structuredClone(variants[i%variants.length])}));
  const project={id:1,name:'布局验证',context_id:'test',settings:{time_scale:'minutes',milestones:[],recipe_productivity:[],infinite_levels:[],ignore_productivity:false,mining_productivity:0,all_accessible:true,quality_limit:'legendary'},planning:{preserve_existing_mechanics:false,alternative_count:1,machine_preferences:[],enumerate_modules:[],enumerate_beacons:[]},scopes:[{id:2,discover_sites:false,name:'65 机制 · 混合品质',settings:{location:null,surface:null},targets:[{id:1,flow:{Item:q('iron-plate')},amount:1}],external_inputs:[],target_expressions:[],mechanics,strict_source:true,strict_sink:true}]};
  const doc={projects:[project]};
  // Shared desktop reply for timing tests that offer two destinations.
  window.__testPlanetCatalog = catalog => {
    const planets = [{kind:'planet',name:'nauvis'}, {kind:'planet',name:'fulgora'}];
    return {...catalog,
      locations:[...planets, {kind:'space'}, {kind:'space',orbit:'nauvis'}, {kind:'space',orbit:'fulgora'}],
      entries:[...catalog.entries,...planets.map(p => ({...p,localized_name:p.name,categories:[],
        group:'environment',subgroup:'planet',order:p.name}))],
    };
  };
  const ctx={id:'test',name:'vanilla-2.1',created_at:0,game_version:'2.1.22',mods:[],loaded:true,groups:[],icon_root:null,active:true};
  let callbacks=new Map(),callbackId=1; const calls=[]; window.__layoutCalls=calls; window.__layoutDocument=doc;
  const axis=window.__testProcessAxis=(source,key,label,catalog,values)=>({
    source,key,label,catalog,distinguishes:true,
    values:{matched:values.length,entries:values.map(([value,text=null])=>({value,text}))},
  });
  const process_menu = {
    count:5,machines:[processes[0].machine,processes[2].machine,processes[3].machine],
    sources:[{provider:'field/test',revision:3,count:4,filterable:true},{provider:'external',revision:4,count:1,filterable:true}],
    axes:[
      axis(null,'tile','地格','tile',[['water'],['brine'],[null,'无地格']]),
      axis(null,'machine','设备','entity',[['assembling-machine-2'],['boiler']]),
      axis(null,'quality','品质','quality',[['rare'],['legendary']]),
    ],
  };
  const index={context_id:'test',qualities:['normal','rare','legendary'],names:{},entries:[],process_menu};
  window.__testProcess=key=>window.__testProcesses.find(({process:p})=>
    p.provider===key.provider && p.revision===key.revision && p.id===key.id);
  // Use provider positions, including repeated presets. Named variants
  // supply recorded responses for searches beyond an exact name.
  window.__suggestions=(items,search='',variants={})=>{
    const entries=items.map((suggestion,ordinal)=>({ordinal,suggestion}))
      .filter(({ordinal,suggestion})=>!search || search===suggestion.name ||
        (Object.hasOwn(variants,search) && variants[search].includes(ordinal)));
    const modes=new Set();
    for(const {suggestion} of entries) for(const {select} of suggestion.preset.fields) {
      if(select?.role==='process') {
        const mode=window.__testProcess(select.value);
        if(mode) modes.add(mode);
      }
    }
    return structuredClone({total:items.length,matched:entries.length,entries,processes:[...modes]});
  };
  // Replay only the exact requests exercised by a scenario. The Rust host
  // owns search, matching and deriving the initial selection from a row.
  const pages=new Map(), focused=new Map();
  const pageKey=(source,picks,search,offset)=>JSON.stringify([source,[...picks].sort(([a],[b])=>a-b),search,offset]);
  const reply=window.__testProcessReply=(source,picks,entries,{search='',focus=false,offset=0,matched=entries.length}={})=>{
    pages.set(pageKey(source,picks,search,offset),{entries,matched});
    if(focus) focused.set(entries[0],{source,picks});
  };
  reply(0,[[0,'water'],[1,'assembling-machine-2'],[2,'rare']],[processes[0]],{focus:true});
  reply(null,[],[processes[0],processes[2],processes[3]],{search:'水'});
  reply(null,[],[],{search:'土地'});
  window.__testRoutes=routes;
  if(routes.length) {
    processes.push(...routes);
    process_menu.count += routes.length;
    const {provider,revision}=routes[0].process;
    process_menu.sources.push({provider,revision,count:routes.length,filterable:true});
    const index=process_menu.axes.length;
    process_menu.axes.push(axis(null,'purpose','用途',null,[['item-route','物品运输']]));
    const picks=[[index,'item-route']];
    reply(null,picks,routes);
    for(const mode of routes) reply(null,picks,[mode],{search:mode.title});
  }
  for(const [name,localized_name] of Object.entries(names)) for(const kind of ['item','entity','recipe','machine','module','fluid','quality','beacon','mining-machine','generator','boiler','reactor','solar-panel','accumulator','tile','resource']) index.entries.push({kind,name,localized_name,group:'test',subgroup:'test',icon_type:kind==='fluid'?'fluid':'item',module_slots:3,categories:['crafting','basic-solid'],fuel_categories:[],fuel_value_j:null,technology_base_level:0,technology_max_level:null});
  for(const entry of index.entries) if(entry.kind==='tile') {entry.tile={fluid:entry.name==='water'?'water':null,destroys_dropped_items:entry.name==='lava'}; if(entry.name==='water') entry.localized_name='湖面';}
  // Both sides of the desktop catalog contract read the same installation.
  // A scenario can supply a different session, active context or installation.
  window.__catalogFrame=()=>{
    const {session='browser', active='test', installation=1}=window.__catalogSource?.() ?? {};
    const ids=new Set([active,...doc.projects.map(p=>p.context_id)].filter(Boolean));
    const catalog_stamps=installation==null ? [] : [...ids].map(id=>[id,{installation,locale:0}]);
    return {session, active_context:active, catalog_stamps};
  };
  // Custom scenarios can still supply their own uniform stamp.
  window.__scopeVersions=(document,stamp)=>document.projects.flatMap(p=>
    p.scopes.map(table=>[p.id,table.id,stamp ?? window.__layoutEdits.version(table)]));
  // These mocks update project defaults only. A missing target must not be
  // treated as null, nor should a local change be applied to the project.
  window.__projectSetting=message=>{
    if(message?.scope!=='settings') return;
    if(message.action.target!==null) throw Error('Expected a project setting with target: null');
    return message.action.action;
  };
  // Logical per-row fixture. Invocations below are counted separately
  // from this helper so tests can distinguish row work from IPC batches.
  window.__expandRow=async args=>{
     const output=(name,quality,n)=>[{Item:q(name,quality)},n];
     const base=[['Electricity',-24000],[{Pollution:{name:'pollution'}},0.12],output('iron-ore','normal',-2),output('iron-plate','normal',1),output('iron-plate','rare',0.1),output('iron-plate','legendary',0.01)];
     return args.mechanic===1 ? [...base,...Array.from({length:18},(_,i)=>output(`extra-${i}`,'normal',i+1))] : base;
  };
  window.__sampleAsset = ({kind,id}) => {
    const canvas = document.createElement('canvas');
    canvas.width = canvas.height = 64;
    const ctx = canvas.getContext('2d');
    ctx.fillStyle = kind === 'quality' ? '#237bea' : kind === 'planet' ? '#348ba8' : '#8b9b65';
    ctx.fillRect(0,0,64,64);
    ctx.fillStyle = '#fff';
    ctx.font = 'bold 14px sans-serif';
    ctx.fillText(id.slice(0,3),6,35);
    return canvas.toDataURL().split(',')[1];
  };
  window.__TAURI_INTERNALS__={
   metadata:{currentWindow:{label:'main'}},
   transformCallback(callback){const id=callbackId++;callbacks.set(id,callback);return id;},
   unregisterCallback(id){callbacks.delete(id);},
   async invoke(command,args={}) {
    calls.push({command,args});
    if(command==='plugin:event|listen') {
     if(args.event==='solve-error') {
      window.__publishSolveError = error=>callbacks.get(args.handler)?.({payload:{session:'browser',...error}});
     }
     if(args.event==='solve-result') {
      window.__publishSolve = result=>callbacks.get(args.handler)?.({payload:{session:'browser',...result}});
      setTimeout(()=>window.__publishSolve({scope:2,revision:0,project:1,status:{status: 'solved', cost:100,mechanics:mechanics.map((m,i)=>({mechanic:m.id,amount:(i+1)/3,cost:4,fuel_draws:[]})),flows:[]},report:{}}),100);
     }
     return callbackId++;
    }
    if(command==='plugin:event|unlisten') return;
    if(command==='plugin:app|version') return '1.5.33';
    if(command==='take_open_requests') return [];
    if(command==='workspace_tabs') {
      const {revision, dirty}=window.__layoutEdits;
      const history=window.__history?.() ?? window.__layoutEdits.history;
      const actions=new Map(history.projects);
      const {session}=window.__catalogFrame();
      return {editors:['factorio'],tabs:doc.projects.map(p=>({
        id:String(p.id),game:'factorio',title:p.name,session:session+':'+revision,
        modified:dirty.includes(p.id),file:null,undo:actions.get(p.id)?.undo ?? null,
        redo:actions.get(p.id)?.redo ?? null,warnings:[],data_name:null,
      }))};
    }
    if(command==='game_capabilities') {
      const installed={
        plan:['optimize'],candidates:['ranked'],pricing:['fast','expanded'],recommend:['catalog'],
        browse:['details'],network:['fafp-ns','attribution'],
      };
      return [{id:'factorio',label:'Factorio',description:'test',capabilities:Object.entries(installed).map(([id, choices])=>({
        id,label:id,description:id,unavailable:null,default_provider:choices[0],
        providers:choices.map(id=>({id,label:id==='fafp-ns'?'FAFP-NS':id,description:id})),
      }))}];
    }
    if(command==='sync_document') {
     // One publication owns both the history cursor and the displayed rows.
     const {revision, history}=window.__layoutEdits;
     return {...window.__catalogFrame(),revision,timeline:history.workspace,offline_generations:[],context_generations:[],
       solve_generations:window.__scopeVersions(doc),update:{kind:'full',document:structuredClone(doc)}};
    }
    if(command==='list_contexts') return {active:'test',contexts:[ctx]};
    if(command==='catalog_index') {
     const {session,catalog_stamps}=window.__catalogFrame();
     const stamp=new Map(catalog_stamps).get(args.contextId);
     if(!stamp) throw Error('未载入目录 '+args.contextId);
     return {locations:[{kind:'space'}],places:[],dimensions:[],...index,session,stamp,context_id:args.contextId};
    }
    if(command==='process_lookup') return args.keys.map(window.__testProcess).filter(Boolean);
    if(command==='process_page') {
      const {focus,search,offset}=args.query;
      let {selection}=args.query;
      const mode=focus && window.__testProcess(focus.process);
      if(mode && mode.machine?.id===focus.machine?.id && mode.machine?.quality===focus.machine?.quality) {
        selection=focused.get(mode)??selection;
      }
      const page=selection && (selection.source==null && !selection.picks.length && !search && offset===0
        ? {entries:window.__testProcesses,matched:window.__testProcesses.length}
        : pages.get(pageKey(selection.source,selection.picks,search,offset)));
      if(!page) throw Error('Unexpected process page: '+JSON.stringify(args.query));
      return structuredClone({selection,...page});
    }
    if(command==='process_coverage' && !args.rules.length) return [];
    if(command==='document_asset') return null;
    if(command==='milestones_ordered' || command==='natural_sources') return [];
      if(command==='accessibility') return {};
    if(command==='productivity') return {recipes:[],mining:0,auto_mining:0,infinite_levels:[],ignore:false};
    if(command==='editor_facts') {
     const device=args.kind?.device?.kind;
     if(!device && !['beacon','fluid'].includes(args.kind))
       throw Error('expected a device role, fluid or beacon: '+JSON.stringify(args.kind));
     const machine=device==='recipe'||device==='mining';
     const boiler=device==='boiler', generator=device==='generator';
     const fusion=device==='fusion-reactor', plasma=device==='fusion-generator';
     const powered=machine||boiler||fusion||device==='reactor';
     const heat=withHeat&&boiler?5000:null;
     const facts={
       module_slots:machine?3:args.kind==='beacon'?2:null,
       uses_beacon_effects:machine||null,uses_module_effects:machine||null,
       machine_energy_source:heat?'heat':powered?'electric':null,
       burner_fuel_categories:fusion?['fusion']:[],burns_fluid:generator||plasma?false:null,
       heat_working_temperature:heat,boiler_mode:boiler?'heat-fluid-inside':null,
     };
     if(device) facts.controls={
       fluid:boiler||generator,converted_fuel:false,input:boiler||generator||plasma,output:boiler,heat,fuel:fusion?'item':null,
     };
     return facts;
    }
    if(command==='prototype_detail') {
     const stat=(key,value,unit)=>({key,value,unit});
     const tile=args.kind==='tile'?{fluid:args.name==='water'?'water':null,destroys_dropped_items:args.name==='lava'}:undefined;
     const qualities=args.kind==='module' ? ['normal','rare','legendary'].map((quality,i)=>({quality,stats:[stat('effect-speed',0.5*(i+1),'percent'),stat('effect-consumption',0.7,'percent')]})):[];
     const product={kind:'item',name:'iron-plate',amount:2,base_rate:1,probability:0.5,productivity:1,amount_min:2,amount_max:6,quality_min:'rare',quality_max:'legendary',quality_change:1,temperature:null,min_temperature:null,max_temperature:null};
     const heat=withHeat&&args.kind==='boiler'?5000:null;
     return {kind:args.kind,name:args.name,localized_name:names[args.name]||args.name,module_slots:args.kind==='beacon'?2:3,uses_beacon_effects:true,machine_energy_source:heat?'heat':'electric',heat_working_temperature:heat,boiler_mode:'heat-fluid-inside',boiler_burns_fluid:false,ingredients:[],results:args.kind==='recipe'?[product,{...product,productivity:2}]:[],categories:[],fuel_value_j:null,fuel_categories:[],rocket_launch_products:[],surface_conditions:[],calculation:{stats:args.kind==='recipe'?[stat('craft-time',2,'seconds')]:[],qualities,tile}};
    }
    if(command==='preview_local_edit')return {changed:true,machine:null,removed_modules:0,cleared_fields:[],issues:[]};
    if(command==='mechanic_options') {
     const {project,scope}=args.request;
     const p=doc.projects.find(p=>p.id===project);
     const table=window.__layoutEdits.findScope(p,scope);
     const template=args.mechanic?.template?.kind;
     const row=table && template ? {type:template} : table?.mechanics.find(row=>row.id===args.mechanic)?.mechanic;
     if(!row) throw Error('missing picker row');
     if(args.field?.prototype==='item'&&row.type==='item-fuel') return {kind:'prototype',role:'item',names:['coal']};
     if(args.field?.prototype==='item'&&(row.type==='tile-dispose'||row.peer)) return null;
     if(args.field?.prototype==='tile'&&row.type==='tile-dispose') return {kind:'prototype',role:'tile',names:['lava']};
     if(args.field?.prototype==='machine') {
       if(!row.machine || row.process) throw Error('not an independently selectable machine');
       const catalog=({recipe:'machine', mining:'mining-machine', solar:'solar-panel'})[row.type]??row.type;
       return {kind:'prototype',role:'machine',names:index.entries.filter(entry=>entry.kind===catalog).map(entry=>entry.name)};
     }
     if(args.field==='module'||args.field?.['beacon-module']){
       const config=row.modules;
       const tower=config?.beacons[args.field?.['beacon-module']?.beacon];
       return {kind:'module',names:['speed-module-3','quality-module-3'],
         slots:tower?2*tower.count:3,used:tower?tower.modules.reduce((n,[,count])=>n+count,0):config.modules.length};
     }
     if(args.field?.prototype==='resource'||args.field?.prototype==='fluid') return null;
     throw Error('unexpected fixture picker '+JSON.stringify(args));
    }
    if(command==='mechanic_preview_batch') {
     const {project,scope}=args.request;
     const current=doc.projects.find(p=>p.id===project);
     if(args.rows.length>512)throw Error('unbounded preview');
     const owner=window.__layoutEdits.findScope(current,scope);
     if(!owner)throw Error('unknown preview scope');
     const balance=owner.settings?.surface ? {continuous_daylight:true,peak_power:180000,average_power:180000,surplus_per_cycle:0,cycle_seconds:0,recommended_accumulators:0,accumulator_capacity:0} : {continuous_daylight:false,peak_power:60000,average_power:42000,surplus_per_cycle:100,cycle_seconds:420,recommended_accumulators:0.84,accumulator_capacity:5000000};
     return Promise.all(args.rows.map(async ([index,mechanic])=>{
      // Match select_page: a moved row invalidates only its own slot.
      const row=owner.mechanics[index];
      if(!row || row.id!==mechanic)return null;
      const address={project,factory:scope,mechanic};
      calls.push({command:'fixture:expand',args:address});
      try {
       const data=await window.__expandRow(address);
       const solar_balance=row.mechanic.type==='solar' ? balance : undefined;
       return {id:mechanic,flows:data.map(([flow,value])=>[{location:row.location??owner.default_location??null,flow},value]),solar_balance};
      } catch { return null; }
     }));
    }
    if(command==='dispatch') return window.__layoutEdits.dispatch(args,project);
    throw Error(`Unmocked command ${command}`);
   }
  };
  window.__TAURI_EVENT_PLUGIN_INTERNALS__={unregisterListener(){}};
 },{count,withHeat,routes});

}
async function checkRows(page) {
  const geometry = await page.locator(".mech-card").evaluateAll((cards) => cards.map((card) => ({
    height: card.getBoundingClientRect().height,
    leftOverflow: card.querySelector(".identity").scrollWidth > card.querySelector(".identity").clientWidth,
  })));
  assert.ok(geometry.length > 0);
  assert.ok(geometry.every((card) => card.height === 84), JSON.stringify(geometry));
  assert.ok(geometry.every((card) => !card.leftOverflow), "mechanism configuration overflows its column");
  assert.equal(await page.evaluate(() => document.body.scrollWidth > innerWidth), false);
}

async function checkFluidFuel(browser, url) {
  const page = await browser.newPage({viewport:{width:1600,height:1000}});
  const errors = [];
  page.on('pageerror', error => errors.push(error.message));
  await seed(page, 5);
  await page.addInitScript(() => {
    const factory = window.__layoutDocument.projects[0].scopes[0];
    factory.mechanics[2].mechanic.fuel = {kind:'fluid', fluid:'water', temperature:91};
    factory.mechanics[3].mechanic.output = null;
    const invoke = window.__TAURI_INTERNALS__.invoke;
    window.__TAURI_INTERNALS__.invoke = async (command, args={}) => {
      if (command === 'mechanic_options' && args.field === 'fuel') {
        const row = factory.mechanics.find(row => row.id === args.mechanic);
        if (args.request.scope !== factory.id || !row) throw Error('wrong fuel inlet: ' + JSON.stringify(args));
        return {kind:'fuel',inlet:'fluid', names:[row.mechanic.type === 'mining' ? 'water' : 'steam']};
      }
      const result = await invoke(command, args);
      if (command === 'catalog_index') {
        for (const entry of result.entries) {
          if (entry.kind === 'fluid' && ['water', 'steam'].includes(entry.name)) {
            entry.categories = ['fluid-heat'];
          }
        }
      }
      if (command === 'editor_facts' && ['recipe','mining','boiler','reactor'].includes(args.kind.device?.kind)) {
        result.machine_energy_source = 'fluid';
        result.controls.fuel = 'fluid';
        if (args.kind.device?.kind === 'boiler') {
          result.boiler_mode = 'output-to-separate-pipe';
          result.controls.output = false;
        }
        result.burns_fluid = args.kind.device?.kind === 'mining';
        result.fuel_fluid_filter = result.burns_fluid ? 'water' : 'steam';
        result.fluid_filter = 'water';
      }
      return result;
    };
  });
  await page.goto(url);
  const fuel = page.getByLabel('燃料温度', {exact:true});
  const settings = id => page.locator(`[data-mechanic-editor="${id}"] .settings-button`);
  for (const id of [1, 4, 5]) {
    await settings(id).click();
    await page.getByRole('button',{name:'燃料：自动', exact:true}).click();
    const picker = page.getByRole('dialog', {name:'选择燃料', exact:true});
    await picker.waitFor();
    assert.equal(await picker.getByRole('button', {name:'水', exact:true}).count(), 0);
    await picker.getByRole('button', {name:'蒸汽', exact:true}).click();
    await picker.waitFor({state:'detached', timeout: 3000}).catch(error => {
      throw Error(`fluid fuel selection for #${id}: ${error.message}; page errors: ${errors}`);
    });
    await waitFor(() => page.evaluate(id => window.__layoutDocument.projects[0].scopes[0].mechanics[id-1].mechanic.fuel?.fluid === 'steam', id));
    if (await settings(id).getAttribute('aria-expanded') !== 'true') await settings(id).click();
    if (id === 4) {
      const boiler = page.getByRole('dialog', {name:'锅炉设置'});
      assert.equal(await boiler.getByLabel('温度', {exact:true}).inputValue(), '15');
      assert.equal(await boiler.getByLabel('输出温度', {exact:true}).count(), 0);
    }
    await page.getByText('请输入高于流体默认温度的值，默认温度无法供热。').waitFor();
    await fuel.fill('215.125');
    await fuel.press('Tab');
    await waitFor(() => page.evaluate(id => window.__layoutDocument.projects[0].scopes[0].mechanics[id-1].mechanic.fuel.temperature === 215.125, id));
    if (id === 1) {
      await page.getByRole('button',{name:'蒸汽', exact:true}).click();
      await picker.waitFor();
      // The active item is preselected. Toggle it off, then on again.
      const steam = picker.getByRole('button',{name:'蒸汽',exact:true});
      await steam.click();
      await steam.click();
      await picker.waitFor({state:'detached'});
      assert.equal(await page.evaluate(() => window.__layoutDocument.projects[0].scopes[0].mechanics[0].mechanic.fuel.temperature), 215.125);
    }
    await page.keyboard.press('Escape');
    await fuel.waitFor({state:'detached'});
  }
  await settings(3).click();
  await page.getByRole('button',{name:'恢复自动', exact:true}).waitFor();
  await fuel.waitFor();
  assert.equal(await fuel.inputValue(), '91');
  const stored = () => page.evaluate(() => window.__layoutDocument.projects[0].scopes[0].mechanics[2].mechanic.fuel);
  await fuel.fill('91.75');
  await fuel.press('Tab');
  await waitFor(async () => (await stored()).temperature === 91.75);
  await fuel.fill('');
  await fuel.press('Tab');
  await waitFor(async () => (await stored()).temperature == null);
  assert.deepEqual(await stored(), {kind:'fluid', fluid:'water', temperature:null},
    'clearing the temperature must not clear the explicit fuel');
  // The same name occurs on both hosts. Their fuel filters differ, so
  // treating the device request as a string or caching by name is unsafe.
  const devices = await page.evaluate(() => [...new Set(window.__layoutCalls
    .filter(({command, args}) => command === 'editor_facts' && args.name === 'assembling-machine-2')
    .map(({args}) => args.kind.device?.kind))].sort());
  assert.deepEqual(devices, ['mining', 'recipe']);
  assert.deepEqual(errors, []);
  await page.close();
}

async function checkStoredFuels(browser, url) {
  const page = await browser.newPage({viewport:{width:1600,height:1000}});
  const errors = [];
  page.on('pageerror', error => errors.push(error.message));
  await seed(page, 5);
  await page.addInitScript(() => {
    const rows = window.__layoutDocument.projects[0].scopes[0].mechanics;
    rows[0].mechanic.fuel = {kind:'item', item:{id:'coal', quality:'retired'}};
    rows[3].mechanic.fuel = {kind:'fluid', fluid:'steam', temperature:211};
    const invoke = window.__TAURI_INTERNALS__.invoke;
    window.__fuelRequests = 0;
    window.__TAURI_INTERNALS__.invoke = async (command, args={}) => {
      if (command === 'editor_facts' && args.kind.device?.kind === 'boiler') return null;
      if (command === 'mechanic_options' && args.field === 'fuel') window.__fuelRequests++;
      return invoke(command,args);
    };
  });
  await page.goto(url);
  const settings = id => page.locator(`[data-mechanic-editor="${id}"] .settings-button`);
  await settings(1).click();
  const legacy = page.getByRole('button',{name:/retired/});
  await legacy.waitFor();
  assert.equal(await legacy.isDisabled(), true);
  const rows = () => page.evaluate(() => window.__layoutDocument.projects[0].scopes[0].mechanics);
  assert.equal((await rows())[0].mechanic.fuel.item.quality,'retired');
  await page.getByRole('button',{name:'恢复自动',exact:true}).click();
  await waitFor(async () => (await rows())[0].mechanic.fuel === null);
  await settings(1).waitFor({state:'detached'});
  await settings(4).click();
  await page.getByText('没有设备原型，温度按草稿编辑。').waitFor();
  assert.equal(await page.getByLabel('输出温度',{exact:true}).inputValue(),'165');
  assert.equal(await page.getByLabel('供热温度（℃）',{exact:true}).inputValue(),'');
  const field = page.getByLabel('燃料温度',{exact:true});
  assert.equal(await field.inputValue(),'211');
  await field.fill('220');
  await field.press('Tab');
  await waitFor(async () => (await rows())[3].mechanic.fuel.temperature === 220);
  assert.equal(await page.evaluate(() => window.__fuelRequests),0,'rendering and restoring do not fetch picker lists');
  assert.deepEqual(errors, []);
  await page.close();
}

async function run() {
  return withBrowser({ port: Number(process.env.UI_TEST_PORT || 5197), attempts: 100 }, async (browser, url) => {
    await checkFluidFuel(browser, url);
    await checkStoredFuels(browser, url);
    const page = await browser.newPage({ viewport: { width: 1600, height: 1000 } });
    const errors = [];
    page.on("pageerror", (error) => errors.push(error.stack || error.message));
    await seed(page, 65, true);
    await page.goto(url);
    await page.waitForSelector('.mech-card[data-mechanic-id="1"]');
    await waitFor(async () => (await page.locator('.mech-card .amount').count()) === 65);
    await checkRows(page);
    // HoverCard updates position on same-icon movement, stays open when entered, shows hint, and emits no native title.
    const configPreviewIcon = page.locator('[data-mechanic-id="1"] .config-preview .hover-icon').first();
    assert.equal(await page.locator('[data-mechanic-id="1"] .config-preview').getAttribute('title'), null, 'no native title on config-preview with HoverIcon');
    assert.equal(await configPreviewIcon.getAttribute('title'), null, 'HoverIcon trigger omits native title');
    assert.equal(await configPreviewIcon.locator('img, .placeholder').first().getAttribute('title'), null, 'inner Icon suppresses native title');
    const previewIconBox = await configPreviewIcon.boundingBox();
    await page.mouse.move(previewIconBox.x + 3, previewIconBox.y + 3);
    await page.getByRole('tooltip').waitFor();
    assert.ok((await page.getByRole('tooltip').textContent()).includes('稀有基础值'));
    assert.ok((await page.getByRole('tooltip').textContent()).includes('+100%'));
    assert.match(await page.getByRole('tooltip').locator('.hover-hint').textContent(), /点击编辑插件与插件塔/);
    const tooltipBeforeMove = await page.getByRole('tooltip').boundingBox();
    await page.mouse.move(previewIconBox.x + previewIconBox.width - 3, previewIconBox.y + previewIconBox.height - 3);
    await waitFor(async () => {
      const next = await page.getByRole('tooltip').boundingBox();
      return next && (Math.abs(next.x - tooltipBeforeMove.x) >= 3 || Math.abs(next.y - tooltipBeforeMove.y) >= 3);
    });
    const tooltipBeforeEnter = await page.getByRole('tooltip').boundingBox();
    await page.getByRole('tooltip').hover();
    await pause(220);
    assert.equal(await page.getByRole('tooltip').count(),1,'tooltip can be entered for scrolling');
    assert.deepEqual(await page.getByRole('tooltip').boundingBox(), tooltipBeforeEnter, 'tooltip stays frozen while hovered');
    await page.mouse.move(1200,80);
    await page.getByRole('tooltip').waitFor({state:'detached'});
    await page.locator('[data-mechanic-id="1"] .flow-strip .hover-icon').first().hover();
    await page.getByRole('tooltip').waitFor();
    assert.match(await page.getByRole('tooltip').textContent(),/实际消耗.*8 kW/);
    assert.match(await page.getByRole('tooltip').locator('.hover-hint').textContent(),/左键打开快捷操作/);
    await page.mouse.move(1200,80);
    await page.getByRole('tooltip').waitFor({state:'detached'});
    // Repeated products retain their productivity split without raw probability metadata.
    await page.locator('[data-mechanic-id="1"] .primary .hover-icon').hover();
    await page.getByRole('tooltip').waitFor();
    assert.equal(await page.getByRole('tooltip').locator('.flow-row').count(),2);
    const productRows=page.getByRole('tooltip').locator('.flow-row');
    assert.equal(await productRows.nth(0).locator('.quantity strong').textContent(),'1 + 1');
    assert.equal(await productRows.nth(1).locator('.quantity strong').textContent(),'0 + 2');
    assert.doesNotMatch(await page.getByRole('tooltip').textContent(),/概率|原始|50%/);
    assert.match(await page.getByRole('tooltip').textContent(),/不受产能加成部分 \+ 可享受产能加成部分/);
    if(process.env.UI_TEST_SCREENSHOT) await page.screenshot({path:process.env.UI_TEST_SCREENSHOT});
    // The narrow layout moves the trigger away from the pointer. Stay on the open card
    // so this checks its resize behavior independently of the mouse-leave timeout.
    await page.getByRole('tooltip').hover();
    await page.setViewportSize({width:800,height:600});
    // The resize event and ResizeObserver update Svelte geometry asynchronously.
    await waitFor(async()=>{
      const bounds=await page.getByRole('tooltip').boundingBox();
      return bounds && bounds.x>=0 && bounds.y>=0 && bounds.x+bounds.width<=800 && bounds.y+bounds.height<=600;
    });
    await page.setViewportSize({width:1600,height:1000});
    await page.mouse.move(1200,80);
    await page.getByRole('tooltip').waitFor({state:'detached'});
    // Catalog role search is independent of the prototype browser.
    {
      const row=page.locator('[data-mechanic-row="15"]');
      await row.scrollIntoViewIfNeeded();
      await row.getByRole('button',{name:'更换生产方式'}).click();
      const selector=page.getByRole('dialog',{name:'选择生产方式'});
      await selector.getByRole('button',{name:'同一来源'}).waitFor();
      await selector.getByRole('button',{name:'全部组合'}).click();
      const calls=await page.evaluate(()=>window.__layoutCalls.filter(call=>call.command==='prototype_detail').length);
      await selector.getByRole('searchbox').fill('水');
      await waitFor(async()=>await selector.locator('.choice').count()===3);
      assert.ok((await selector.locator('.choice').allTextContents()).every(text=>text.includes('湖面')));
      await selector.getByRole('searchbox').fill('土地');
      await selector.getByText(/没有符合条件/).waitFor();
      assert.equal(await selector.locator('.choice').count(),0);
      assert.equal(await page.evaluate(()=>window.__layoutCalls.filter(call=>call.command==='prototype_detail').length),calls);
      await page.keyboard.press('Escape');
    }
    // Physical disposal capabilities are enforced even when all prototypes are accessible.
    {
      const row=page.locator('[data-mechanic-row="16"]');
      await row.scrollIntoViewIfNeeded();
      await row.locator('[aria-label="选择可销毁物品的地格"]').click();
      const selector=page.locator('.backdrop [aria-modal="true"]');
      await selector.waitFor();
      assert.equal(await selector.locator('.search-list > button').count(),1);
      assert.equal(await selector.locator('.search-list > button').getAttribute('aria-label'),'岩浆');
      const calls=await page.evaluate(()=>window.__layoutCalls.filter(call=>call.command==='prototype_detail').length);
      await selector.getByRole('textbox').fill('土地');
      assert.equal(await selector.locator('.sg-items > button, .search-list > button').count(),0);
      assert.equal(await page.evaluate(()=>window.__layoutCalls.filter(call=>call.command==='prototype_detail').length),calls,'tile filtering makes no detail requests');
      await page.keyboard.press('Escape');
    }
    await page.locator('.center').evaluate(node=>node.scrollTop=0);
    assert.equal(await page.locator('.mechanic-row').count(), 65);
    const first = page.locator('[data-mechanic-id="1"]');
    assert.match(await first.locator('.config-preview').getAttribute('aria-label'), /8 座塔（1 组配置）/);
    assert.equal(await first.locator('.config-preview').getAttribute('title'), null);
    await first.locator('.enabled').click();
    await waitFor(async () => (await first.locator('.enabled').getAttribute('aria-checked')) === 'false');
    await first.locator('.enabled').click();
    await first.locator('.config-preview').click();
    const editor = page.getByRole('dialog', { name: '插件与插件塔', exact: true });
    await editor.waitFor();
    await editor.locator('[aria-label^="插件槽 1"]').click();
    await page.locator('.backdrop [aria-modal="true"]').waitFor();
    const prototypePicker=page.locator('.backdrop [aria-modal="true"]');
    // Space in search input and pointer drag from inside modal to backdrop must not close the modal.
    const pickerSearch = prototypePicker.getByRole('textbox');
    await pickerSearch.focus();
    await page.keyboard.type('iron plate');
    assert.equal(await prototypePicker.count(), 1, 'typing Space inside search input keeps modal open');
    assert.equal(await pickerSearch.inputValue(), 'iron plate');
    await pickerSearch.fill('');
    const modalHeadBox = await prototypePicker.locator('.modal-head').boundingBox();
    await page.mouse.move(modalHeadBox.x + modalHeadBox.width / 2, modalHeadBox.y + modalHeadBox.height / 2);
    await page.mouse.down();
    await page.mouse.move(10, 10);
    await page.mouse.up();
    await pause(80);
    assert.equal(await prototypePicker.count(), 1, 'dragging out from inside modal to backdrop does not close modal');
    await prototypePicker.locator('.q-chip[aria-label="传说"]').click();
    await prototypePicker.locator('.sg-items > button[aria-label="品质插件 3"]').hover();
    await page.getByRole('tooltip').waitFor();
    assert.match(await page.getByRole('tooltip').textContent(),/传说基础值/);
    assert.match(await page.getByRole('tooltip').textContent(),/\+150%/);
    assert.equal(await page.evaluate(()=>window.__layoutCalls.filter(call=>call.command==='prototype_detail' && call.args.kind==='module' && call.args.name==='quality-module-3').length),1,'quality changes reuse the same prototype detail');
    await page.keyboard.press('Escape');
    await page.locator('.backdrop [aria-modal="true"]').waitFor({state:'detached'});
    assert.equal(await editor.count(), 1, 'closing the prototype selector must retain the module editor');
    await page.keyboard.press('Escape');
    await editor.waitFor({state:'detached'});
    assert.equal(await first.locator('.config-preview').evaluate((button) => document.activeElement === button), true);
    await first.locator('.all-flows').click();
    await page.locator('.full-flow-list').waitFor();
    assert.equal(await page.locator('.full-flow-list .flow-chip').count(), 24, 'overflow flows remain accessible');
    assert.ok((await page.locator('.full-flow-list').textContent()).includes('铁矿石'));
    await page.keyboard.press('Escape');
    const boilerRow = page.locator('[data-mechanic-row="4"]');
    await boilerRow.scrollIntoViewIfNeeded();
    await boilerRow.locator('.settings-button').click();
    const boiler = page.getByRole('dialog', {name:'锅炉设置', exact:true});
    const supply = boiler.getByLabel('供热温度（℃）', {exact:true});
    const output = boiler.getByLabel('输出温度', {exact:true});
    const temperatureEdits = () => page.evaluate(() => window.__layoutCalls.filter(c =>
      c.command === 'dispatch' && c.args.message.action?.action?.mechanic?.action?.['set-temperature']).length);
    const previousEdits = await temperatureEdits();
    for (const invalid of ['1e-400', '-1e-400']) {
      await output.fill(invalid);
      await output.press('Tab');
      assert.equal(await output.evaluate(input=>input.validity.valid),false);
      assert.equal(await temperatureEdits(), previousEdits);
    }
    // No i32 range or integral step on the wire. The runtime still validates
    // what each particular boiler supports.
    for (const exact of [2147483648, 200, 200.5]) {
      await output.fill(String(exact));
      await output.press('Tab');
      assert.equal(await output.evaluate(input => input.validity.valid), true);
      await waitFor(() => page.evaluate(value =>
        window.__layoutDocument.projects[0].scopes[0].mechanics.find(m=>m.id===4).mechanic.output === value, exact));
    }
    await supply.fill('5000');
    await supply.press('Tab');
    assert.equal(await supply.evaluate(input=>input.validity.valid),false);
    await supply.fill('5000.01');
    await supply.press('Tab');
    await waitFor(() => page.evaluate(() => window.__layoutDocument.projects[0].scopes[0].mechanics.find(m=>m.id===4).mechanic.heat===5000.01));
    await boiler.getByLabel('温度', {exact:true}).fill('-0.25');
    await boiler.getByRole('button', {name:'关闭', exact:true}).click();
    await waitFor(() => page.evaluate(() => window.__layoutDocument.projects[0].scopes[0].mechanics.find(m=>m.id===4).mechanic.input===-0.25));
    await boilerRow.locator('.settings-button').click();
    assert.equal(await supply.inputValue(),'5000.01');
    assert.equal(await output.inputValue(),'200.5');
    assert.equal(await boiler.getByLabel('温度', {exact:true}).inputValue(), '-0.25');
    await supply.fill('');
    await supply.press('Tab');
    await waitFor(() => page.evaluate(() => window.__layoutDocument.projects[0].scopes[0].mechanics.find(m=>m.id===4).mechanic.heat===null));
    await boiler.getByRole('button', {name:'关闭',exact:true}).click();
    for (const width of [1920, 1024, 800]) {
      await page.setViewportSize({width, height:900});
      await checkRows(page);
    }
    await page.setViewportSize({width:1600,height:1000});
    await page.locator('.center').evaluate((node) => node.scrollTop = 0);
    // Merged groups, rather than raw mechanisms, are the actual draggable children.
    const group = page.locator('.mech-list > .mech-group').first();
    const dragStart = await page.evaluate(() => window.__layoutCalls.length);
    await group.focus();
    await page.keyboard.press('Space');
    await page.keyboard.press('ArrowDown');
    await page.keyboard.press('Space');
    await waitFor(() => page.evaluate(() => window.__layoutDocument.projects[0].scopes[0].mechanics[0].id === 3));
    const ids = await page.evaluate(() => window.__layoutDocument.projects[0].scopes[0].mechanics.map(m=>m.id));
    assert.equal(new Set(ids).size,65);
    assert.equal(ids.length,65);
    const moves = await page.evaluate(start => window.__layoutCalls.slice(start)
      .filter(call=>call.command==='dispatch' && call.args.message.action?.action?.['mechanic-list'])
      .map(call=>call.args), dragStart);
    assert.equal(moves.length,1,'a group drag commits one guarded edit');
    assert.equal(moves[0].expected?.session,'browser');
    assert.deepEqual(moves[0].message,{scope:'edit',action:{project:1,target:2,
      action:{'mechanic-list':{'set-order':{mechanics:ids}}}}});
    assert.deepEqual(errors, []);
    await page.close();

    const longPage = await browser.newPage({viewport:{width:1600,height:1000}});
    longPage.on('pageerror',error=>errors.push(error.stack || error.message));
    await seed(longPage,1000);
    await longPage.goto(url);
    await longPage.waitForSelector('.mech-card');
    await checkRows(longPage);
    assert.equal(await longPage.locator('.mechanic-row').count(),1000);
    const mounted = await longPage.locator('.mech-card').count();
    assert.ok(mounted < 35, `mounted ${mounted} cards for 1000 rows`);
    const requests = await longPage.evaluate(()=>window.__layoutCalls.filter(c=>c.command==='fixture:expand').length);
    assert.ok(requests < 35, `requested ${requests} mechanism expansions on the first screen`);
    await longPage.locator('[data-mechanic-id="1"] .config-preview').click();
    await longPage.getByRole('dialog',{name:'插件与插件塔',exact:true}).waitFor();
    await longPage.locator('.center').evaluate(node=>node.scrollTop=node.scrollHeight);
    await pause(150);
    assert.equal(await longPage.locator('[data-mechanic-id="1"]').count(),1,'an open editor pins its card while scrolling');
    await longPage.mouse.click(1000,75);
    await longPage.locator('.secondary-menu').waitFor({state:'detached'});
    await waitFor(async()=>await longPage.locator('[data-mechanic-id="1"]').count()===0);
    await longPage.locator('[data-mechanic-row="1000"]').scrollIntoViewIfNeeded();
    await longPage.waitForSelector('[data-mechanic-id="1000"]');
    await checkRows(longPage);
    assert.ok(await longPage.locator('.mech-card').count()<35);
    // Every heterogenous mechanism still exposes its appropriate parameters.
    for(const id of [3,4,5,6,7,8,9,10,11,12,13,14,15,16]) {
      await longPage.locator(`[data-mechanic-row="${id}"]`).scrollIntoViewIfNeeded();
      await longPage.waitForSelector(`[data-mechanic-id="${id}"]`);
    }
    await longPage.setViewportSize({width:800,height:900});
    await pause(200);
    assert.ok(await longPage.locator('.mech-card').count()<35, 'narrow workspaces retain virtual mounting');
    await longPage.setViewportSize({width:1600,height:1000});
    await pause(200);
    assert.ok(await longPage.locator('.mech-card').count()<35, 'resize restores the column scroll root');
    assert.deepEqual(errors,[]);
    // A move into orbit removes storage demand. The saved grade remains editable.
    await longPage.locator('[data-mechanic-row="6"]').scrollIntoViewIfNeeded();
    await longPage.waitForSelector('[data-mechanic-id="6"]');
    assert.equal(await longPage.locator('[data-mechanic-id="6"] [aria-label="更换蓄电器"]').count(),1);
    await longPage.evaluate(async () => {
      const {runtime}=await import('/src/lib/runtime/store.svelte.ts');
      window.__layoutDocument.projects[0].scopes[0].settings.surface='space-platform';
      await runtime.refresh();
    });
    await waitFor(async()=>await longPage.locator('[data-mechanic-id="6"] [aria-label="更换蓄电器"]').count()===0);
    const reserve=longPage.locator('[data-mechanic-id="6"] [data-component="accumulator"]');
    await reserve.getByText('未生效',{exact:true}).waitFor();
    assert.match(await reserve.getAttribute('aria-label'), /持续日照，不参与配平/);
    await longPage.locator('[data-mechanic-id="6"] .settings-button').click();
    const solarDialog=longPage.getByRole('dialog',{name:'太阳能设置',exact:true});
    await solarDialog.waitFor();
    await waitFor(async()=>/持续发电.*W.*无需蓄电器/.test(await solarDialog.textContent()));
    assert.match(await solarDialog.textContent(), /保留的品质仍计入品质上限/);
    assert.equal(await solarDialog.getByRole('button',{name:/蓄电器/}).count(),0);
    await longPage.keyboard.press('Escape');
    await solarDialog.waitFor({state:'detached'});
    await reserve.click();
    const reservePicker=longPage.locator('.backdrop [aria-modal="true"]');
    await reservePicker.locator('.q-chip[aria-label="稀有"]').click();
    await reservePicker.getByRole('button',{name:/^确定/}).click();
    await reservePicker.waitFor({state:'detached'});
    await waitFor(()=>longPage.evaluate(()=>window.__layoutDocument.projects[0].scopes[0].mechanics
      .find(m=>m.id===6).mechanic.accumulator.quality==='rare'));
    await reserve.getByText('未生效',{exact:true}).waitFor();
    await longPage.evaluate(async () => {
      const {runtime}=await import('/src/lib/runtime/store.svelte.ts');
      window.__layoutDocument.projects[0].scopes[0].settings.surface=null;
      await runtime.refresh();
    });
    await waitFor(async()=>await longPage.locator('[data-mechanic-id="6"] [aria-label="更换蓄电器"]').count()===1);
    assert.equal(await reserve.getByText('未生效',{exact:true}).count(),0);
    const selectionChecks = await longPage.evaluate(async () => {
      const {runtime} = await import('/src/lib/runtime/store.svelte.ts');
      const doc = window.__layoutDocument;
      const original = structuredClone(doc.projects[0]);
      const other = structuredClone(original);
      other.id=10001; other.name='第二项目';
      other.scopes[0].id=10002;
      other.scopes.push({...structuredClone(other.scopes[0]),id:10003});
      doc.projects.push(other);
      const seen=[];
      const snapshot=()=>seen.push([runtime.selectedProjectId,runtime.selectedTarget ?? null]);
      await runtime.refresh(); snapshot(); // refresh preserves the current selection
      await runtime.selectProject(10001); snapshot(); // switching selects its first factory
      await runtime.selectScope({project:10001,target:10003});
      await runtime.selectProject(10001); snapshot(); // selecting the same tab keeps its factory
      await runtime.selectScope({project:10001,target:10002}); snapshot();
      await runtime.selectProject(null); snapshot();
      await runtime.selectProject(10001);
      await runtime.selectScope({project:10001,target:10003});
      doc.projects[1].scopes.pop();
      await runtime.refresh(); snapshot(); // external factory removal falls back
      doc.projects.pop();
      await runtime.refresh(); snapshot(); // external project removal falls back
      doc.projects[0].scopes=[];
      await runtime.refresh(); snapshot(); // an empty project may have no factory
      doc.projects[0].scopes=[structuredClone(original.scopes[0])];
      await runtime.refresh(); snapshot(); // an externally added factory is selected
      doc.projects=[];
      await runtime.refresh(); snapshot(); // no projects means both ids are null
      doc.projects=[original];
      await runtime.refresh(); snapshot(); // reopen/import fills both ids
      await runtime.newProject('带默认工厂'); snapshot();
      return seen;
    });
    assert.deepEqual(selectionChecks, [[1,2],[10001,10002],[10001,10003],[10001,10002],[1,2],[10001,10002],[1,2],[1,null],[1,2],[null,null],[1,2],[11,12]]);
    assert.deepEqual(errors,[]);
    console.log(JSON.stringify({rows:1000,initialMounted:mounted,initialFlowRequests:requests,rowHeight:84,checks:'layout, nested selectors, hover tracking, backdrop drag/space safety, focus, parameters, group reorder, virtual mounting, project/factory selection'},null,2));
  });
}
if (require.main === module) run().catch(error=>{console.error(error);process.exitCode=1});
module.exports = { seed, waitFor };
