const { withBrowser } = require('./browser-harness.cjs');
const {seed,waitFor}=require('./mechanic-layout.cjs');
const assert = require('node:assert/strict');

withBrowser({ port: 5224 }, async (browser, url) => {
  const page=await browser.newPage({viewport:{width:1600,height:1000}}),errors=[];
  page.on('pageerror',error=>{errors.push(String(error));console.log('PAGE ERROR:',error.stack||String(error));});
  await seed(page,0);
  await page.addInitScript(()=>{
   const doc=window.__layoutDocument,raw=window.__TAURI_INTERNALS__.invoke;let next=100,revision=0;
   doc.projects[0].universes=[];
   doc.projects[0].settings.time_scale='seconds';
   window.__additions=[];
   window.__TAURI_INTERNALS__.invoke=async(command,args={})=>{
    if(command==='sync_document') {
      const reply=await raw(command,args);
      revision=Math.max(revision,reply.revision);
      return {...reply,revision,solve_generations:window.__scopeVersions(doc,revision)};
    }
    if (command === 'solve_scope' && 'universe' in args.target) return {session:'browser',scope:'universe',result:{project:args.project,universe:args.target.universe,revision,status:{status:'solved',cost:0,mechanics:[],flows:[]},report:{}}};
    if(command==='dispatch'&&args.message.action?.action){
     const {project:p,factory:f,target,action:a}=args.message.action,project=doc.projects.find(pj=>pj.id===p),factory=project?.factories.find(fa=>fa.id===(target?.factory??f));
     const table=a.table;
     const created={mechanics:[],universes:[],targets:[],external_inputs:[]};
     if(a['add-universe']) {const id=next++;project.universes.push({id,name:a['add-universe'].name,mechanics:[],targets:[],external_inputs:[],target_expressions:[],strict_source:true,strict_sink:false});created.universes.push(id);}
     else if(a['add-mechanic']){
      window.__additions.push(JSON.parse(JSON.stringify(args.message)));
      const id=next++, {kind,fields}=a['add-mechanic'].mechanic;
      const item=fields.find(f=>f.select?.role==='item').select.value;
      factory.mechanics.push({id,enabled:true,mechanic:{type:kind,item}});created.mechanics.push(id);
     }
     else if(table?.target?.add){const id=next++;factory.targets.push({id,...table.target.add});created.targets.push(id);}
     else if(table?.['external-input']?.add){const id=next++;factory.external_inputs.push({...table['external-input'].add,id});created.external_inputs.push(id);}
     else if(table?.target?.['set-amount']){const v=table.target['set-amount'];factory.targets.find(t=>t.id===v.target).amount=v.amount;}
     else if(table?.['external-input']?.['set-penalty']){const v=table['external-input']['set-penalty'];factory.external_inputs.find(i=>i.id===v.input).penalty=v.penalty;}
     else return raw(command,args);
     return {revision:++revision,changed:true,created,commands:[],history:{can_undo:true,can_redo:false}};
    }
    return raw(command,args);
   };
  });
  await page.goto(url);
  await waitFor(async()=>page.evaluate(async()=>{const {runtime:r}=await import('/src/lib/runtime/store.svelte.ts');return r.ready}));
  await page.evaluate(async()=>{const {runtime:r}=await import('/src/lib/runtime/store.svelte.ts');await r.newProject('new project');await r.addUniverse('new universe');});
  await page.getByRole('button',{name:'网络',exact:true}).click();
  await waitFor(async()=>await page.getByRole('region',{name:'机制网络视图'}).getAttribute('data-network-ready')==='true');
  await page.getByLabel('网络显示大小').selectOption('1.5');
  await page.getByLabel('能量与污染').check();
  await page.getByLabel('搜索网络节点').fill('universe marker');
  await page.evaluate(async()=>{const {runtime:r}=await import('/src/lib/runtime/store.svelte.ts');await r.selectFactory(r.selectedProject.factories[0].id);});
  await waitFor(async()=>await page.getByRole('region',{name:'机制网络视图'}).getAttribute('data-network-ready')==='true');
  assert.equal(await page.getByLabel('网络显示大小').inputValue(),'1');
  assert.equal(await page.getByLabel('搜索网络节点').inputValue(),'');
  assert.equal(await page.getByLabel('能量与污染').isChecked(),false);
  await page.getByLabel('网络显示大小').selectOption('0.75');
  await page.getByLabel('搜索网络节点').fill('ordinary marker');
  const picker=page.locator('.backdrop [aria-modal="true"]');
  const chooseFuel=async()=>{
   await page.getByRole('button',{name:/添加机制/}).click();
   await page.getByRole('button',{name:'物品燃料',exact:true}).click();
   await picker.getByText('选择燃料',{exact:true}).waitFor();
  };
  const owner=await page.evaluate(async()=>{
    const {runtime:r}=await import('/src/lib/runtime/store.svelte.ts');
    return {project:r.selectedProjectId,target:{factory:r.selectedFactoryId}};
  });
  await chooseFuel();
  assert.deepEqual(await page.evaluate(() => window.__layoutCalls
    .filter(c=>c.command==='mechanic_options' && c.args.field?.prototype==='item')
    .map(({args:{request,mechanic}})=>({project:request.project,target:request.scope,mechanic}))),
    [{...owner,mechanic:{create:'item-fuel'}}]);
  assert.deepEqual(await picker.locator('.sg-items > button').evaluateAll(
    buttons=>buttons.map(button=>button.getAttribute('aria-label'))),['煤炭']);
  await page.keyboard.press('Escape');
  await picker.waitFor({state:'detached'});
  assert.deepEqual(await page.evaluate(()=>window.__additions),[]);
  assert.equal(await page.evaluate(async()=>{
    const {runtime:r}=await import('/src/lib/runtime/store.svelte.ts');
    return r.selectedFactory.mechanics.length;
  }),0,'canceling a template leaves no row on the network');
  await chooseFuel();
  await picker.locator('.q-chip[aria-label="稀有"]').click();
  await picker.getByRole('button',{name:'煤炭',exact:true}).click();
  await picker.waitFor({state:'detached'});
  await waitFor(async()=>page.evaluate(async()=>{const {runtime:r}=await import('/src/lib/runtime/store.svelte.ts');return r.selectedFactory.mechanics.length===1}));
  assert.deepEqual(await page.evaluate(()=>window.__additions),[{scope:'edit',action:{...owner,action:{
    'add-mechanic':{mechanic:{kind:'item-fuel',fields:[{select:{role:'item',value:{id:'coal',quality:'rare'}}}]}},
  }}}]);
  const canvas=page.locator('.network-canvas');
  await waitFor(async()=>canvas.evaluate(el=>el._cyreg?.cy.nodes('[kind="mechanic"]').length===1)).catch(async error=>{
   console.log('STALE STATE',await page.evaluate(async()=>{const {runtime:r}=await import('/src/lib/runtime/store.svelte.ts');return {project:r.selectedProjectId,factory:r.selectedFactoryId,universe:r.selectedUniverseId,mechanics:r.selectedFactory.mechanics.length,search:document.querySelector('[aria-controls^="network-search"]')?.outerHTML,toolbar:document.querySelector('.center .toolbar')?.textContent,graph:document.querySelector('.network-status')?.textContent,nodes:document.querySelector('.network-canvas')._cyreg.cy.nodes().map(n=>({id:n.id(),kind:n.data('kind')})),calls:window.__layoutCalls.slice(-15)}}));throw error;
  });
  await page.evaluate(async()=>{const {runtime:r}=await import('/src/lib/runtime/store.svelte.ts');await r.addTargetFlow({Item:{id:'iron-plate',quality:'normal'}},2);});
  await waitFor(async()=>await page.locator('.targets-panel .row-item').count()===1);
  await page.evaluate(async()=>{const {runtime:r}=await import('/src/lib/runtime/store.svelte.ts');await r.addExternalInputFlow('Electricity',3);});
  await waitFor(async()=>await page.getByRole('region',{name:'外部输入',exact:true}).getByRole('spinbutton').count()===1);
  const targetAmount=page.locator('.targets-panel .row-item input').first();
  await targetAmount.fill('5');await targetAmount.press('Tab');
  const externalCost=page.getByRole('region',{name:'外部输入',exact:true}).getByRole('spinbutton');
  await externalCost.fill('7');await externalCost.press('Tab');
  await waitFor(async()=>page.evaluate(async()=>{const {runtime:r}=await import('/src/lib/runtime/store.svelte.ts');return r.selectedFactory.targets[0].amount===5&&r.selectedFactory.external_inputs[0].penalty===7e-6}));
  assert.equal(await page.locator('.targets-panel .row-item input').first().inputValue(),'5');
  assert.equal(await page.getByRole('region',{name:'外部输入',exact:true}).getByRole('spinbutton').inputValue(),'7');
  await page.evaluate(async()=>{const {runtime:r}=await import('/src/lib/runtime/store.svelte.ts');await r.selectUniverse(r.selectedProject.universes[0].id);});
  await waitFor(async()=>await page.getByRole('region',{name:'机制网络视图'}).getAttribute('data-network-ready')==='true');
  assert.equal(await page.getByLabel('网络显示大小').inputValue(),'1.5');
  assert.equal(await page.getByLabel('搜索网络节点').inputValue(),'universe marker');
  assert.equal(await page.getByLabel('能量与污染').isChecked(),true);
  await page.evaluate(async()=>{const {runtime:r}=await import('/src/lib/runtime/store.svelte.ts');await r.selectFactory(r.selectedProject.factories[0].id);});
  await waitFor(async()=>await page.getByRole('region',{name:'机制网络视图'}).getAttribute('data-network-ready')==='true');
  assert.equal(await page.getByLabel('网络显示大小').inputValue(),'0.75');
  assert.equal(await page.getByLabel('搜索网络节点').inputValue(),'ordinary marker');
  await page.evaluate(async()=>{
    const {runtime:r}=await import('/src/lib/runtime/store.svelte.ts');
    await r.mechanicCommands().addMechanic({kind:'item-fuel',fields:[{select:{role:'item',value:{id:'coal',quality:'normal'}}}]});
  });
  await waitFor(async()=>canvas.evaluate(el=>el._cyreg.cy.nodes('[kind="mechanic"]').length===2));
  assert.deepEqual(errors,[]);
  console.log('Network scope switch passed: immediate mechanism/target/external-input edits and independent view settings across repeated universe/factory switches.');
}).catch(error=>{console.error(error);process.exitCode=1;});
